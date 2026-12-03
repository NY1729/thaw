// Executable object formats `thaw inspect` and the build-time artifact check understand.
// Coff is a PE32+ image (Windows).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ObjFormat {
    Elf,
    MachO,
    Coff,
}

fn obj_format(bytes: &[u8]) -> Result<ObjFormat, String> {
    // Anything that is not Mach-O goes to the ELF reader, which reports "not an ELF64 executable".
    if bytes.get(..4) == Some(&[0xcf, 0xfa, 0xed, 0xfe]) {
        Ok(ObjFormat::MachO)
    } else if bytes.get(..2) == Some(b"MZ") {
        Ok(ObjFormat::Coff)
    } else {
        Ok(ObjFormat::Elf)
    }
}

/// The Thaw artifact metadata section of an executable of any supported format.
fn artifact_section(bytes: &[u8]) -> Result<&[u8], String> {
    match obj_format(bytes)? {
        ObjFormat::Elf => elf_section(bytes, ARTIFACT_SECTION),
        ObjFormat::MachO => macho_section(bytes, b"__thaw_artifact"),
        ObjFormat::Coff => coff_section(bytes, COFF_ARTIFACT_SECTION),
    }
}

/// Offset of the COFF file header (right after the `PE\0\0` signature) of a PE image.
fn coff_header_offset(bytes: &[u8]) -> Result<usize, String> {
    let pe = u32::from_le_bytes(
        bytes
            .get(0x3c..0x40)
            .ok_or("truncated DOS header")?
            .try_into()
            .unwrap(),
    ) as usize;
    if bytes.get(pe..pe + 4) != Some(b"PE\0\0") {
        return Err("not a PE executable".into());
    }
    Ok(pe)
}

/// The raw data of the PE section called `name` (at most 8 bytes: images carry no string table).
fn coff_section<'a>(bytes: &'a [u8], name: &[u8]) -> Result<&'a [u8], String> {
    let pe = coff_header_offset(bytes)?;
    let u16_at = |offset: usize| -> Result<usize, String> {
        let raw = bytes.get(offset..offset + 2).ok_or("truncated PE header")?;
        Ok(u16::from_le_bytes(raw.try_into().unwrap()) as usize)
    };
    let u32_at = |offset: usize| -> Result<usize, String> {
        let raw = bytes.get(offset..offset + 4).ok_or("truncated PE header")?;
        Ok(u32::from_le_bytes(raw.try_into().unwrap()) as usize)
    };
    let sections = u16_at(pe + 6)?;
    let table = pe + 24 + u16_at(pe + 20)?;
    let mut found = None;
    for index in 0..sections {
        let entry = table + index * 40;
        let raw_name = bytes.get(entry..entry + 8).ok_or("truncated PE section table")?;
        let end = raw_name.iter().position(|b| *b == 0).unwrap_or(8);
        if &raw_name[..end] != name {
            continue;
        }
        if found.is_some() {
            return Err("executable contains duplicate Thaw artifact sections".into());
        }
        // VirtualSize is the real payload length; SizeOfRawData is padded to the file alignment.
        let (virtual_size, raw_size, raw_offset) =
            (u32_at(entry + 8)?, u32_at(entry + 16)?, u32_at(entry + 20)?);
        let length = if virtual_size == 0 { raw_size } else { virtual_size.min(raw_size) };
        found = Some(
            bytes
                .get(raw_offset..raw_offset.checked_add(length).ok_or("PE range overflows")?)
                .ok_or("PE section extends beyond file")?,
        );
    }
    found.ok_or_else(|| "executable does not contain a Thaw artifact section".into())
}

/// Little-endian 64-bit Mach-O only (arm64 and x86_64); universal binaries are not read.
fn macho_section<'a>(bytes: &'a [u8], name: &[u8]) -> Result<&'a [u8], String> {
    let u32_at = |offset: usize| -> Result<u32, String> {
        let raw = bytes
            .get(offset..offset + 4)
            .ok_or("truncated Mach-O header")?;
        Ok(u32::from_le_bytes(raw.try_into().unwrap()))
    };
    let u64_at = |offset: usize| -> Result<u64, String> {
        let raw = bytes
            .get(offset..offset + 8)
            .ok_or("truncated Mach-O header")?;
        Ok(u64::from_le_bytes(raw.try_into().unwrap()))
    };
    let padded = |field: &[u8]| {
        field
            .iter()
            .position(|b| *b == 0)
            .map_or(field, |end| &field[..end])
            .to_vec()
    };
    let commands = u32_at(16)?;
    let mut offset = 32usize;
    let mut found = None;
    for _ in 0..commands {
        let (command, size) = (u32_at(offset)?, u32_at(offset + 4)? as usize);
        if size < 8 {
            return Err("Mach-O load command is invalid".into());
        }
        if command == 0x19 {
            // LC_SEGMENT_64: 72-byte header, then `nsects` 80-byte section_64 records.
            for index in 0..u32_at(offset + 64)? as usize {
                let section = offset + 72 + index * 80;
                let sectname = bytes
                    .get(section..section + 16)
                    .ok_or("truncated Mach-O section")?;
                if padded(sectname) != name {
                    continue;
                }
                if found.is_some() {
                    return Err("executable contains duplicate Thaw artifact sections".into());
                }
                let (length, file_offset) = (u64_at(section + 40)?, u32_at(section + 48)? as u64);
                let start = usize::try_from(file_offset).map_err(|_| "Mach-O offset overflows")?;
                let end = start
                    .checked_add(usize::try_from(length).map_err(|_| "Mach-O length overflows")?)
                    .ok_or("Mach-O range overflows")?;
                found = Some(
                    bytes
                        .get(start..end)
                        .ok_or("Mach-O section extends beyond file")?,
                );
            }
        }
        offset += size;
    }
    found.ok_or_else(|| "executable does not contain a Thaw artifact section".into())
}
