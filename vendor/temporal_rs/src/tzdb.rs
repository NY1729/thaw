// We can clean these imports up eventually

#[cfg(feature = "compiled_data")]
#[cfg(test)]
pub use timezone_provider::tzif::CompiledTzdbProvider;
#[cfg(test)]
pub use timezone_provider::tzif::FsTzdbProvider;
