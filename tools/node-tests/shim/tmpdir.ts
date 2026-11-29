// ESM port of nodejs/node test/common/tmpdir.js. Per-process directory (the upstream one is per TEST_THREAD_ID)
// so that tests running in parallel do not share it; run.py removes test/.tmp.* when a run ends.
import fs from 'fs';
import nodePath from 'path';

// ponytail: `path.join` in a non-entry module's top-level initializer yields '.' under thaw (r160e), hence plain concatenation.

const tmpdir: any = {
  path: process.cwd() + '/test/.tmp.' + process.pid,
  refresh() {
    const p: string = tmpdir.path;
    if (!p.includes('.tmp.')) throw new Error('tmpdir shim: refusing to remove ' + p);
    fs.rmSync(p, { recursive: true, force: true });
    fs.mkdirSync(p, { recursive: true });
  },
  resolve(...paths: string[]): string {
    return nodePath.resolve(tmpdir.path, paths.join('/'));
  },
  hasEnoughSpace(_size: number): boolean { return true; },
};
export default tmpdir;
