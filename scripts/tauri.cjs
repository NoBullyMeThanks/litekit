const { spawnSync } = require('node:child_process');
const { existsSync } = require('node:fs');
const { resolve, join } = require('node:path');
const { run, logError } = require('@tauri-apps/cli');
const { productName, version } = require('../src-tauri/tauri.conf.json');

const args = process.argv.slice(2);
const root = resolve(__dirname, '..');

function checkIntegrity(paths) {
  const result = spawnSync(
    'powershell.exe',
    ['-NoProfile', '-NonInteractive', '-File', join(__dirname, 'check-integrity.ps1'), ...paths],
    { stdio: 'inherit', windowsHide: true },
  );
  if (result.error) throw result.error;
  if (result.status !== 0) throw new Error('未通过 Windows 完整性检查，请勿分发本次构建。');
}

async function main() {
  const command = args[0];
  const check = process.platform === 'win32' && ['build', 'bundle'].includes(command)
    && !args.some(arg => ['-h', '--help', '--version'].includes(arg));
  const target = resolve(root, process.env.CARGO_TARGET_DIR || 'src-tauri/target');
  const triple = option('--target', '-t') || process.env.CARGO_BUILD_TARGET;
  const output = join(target, triple || '', args.includes('--debug') || args.includes('-d') ? 'debug' : 'release');
  const binary = join(output, 'litekit.exe');
  const bundleDir = join(output, 'bundle', 'nsis');
  if (check) {
    checkIntegrity([root, join(root, 'src-tauri'), target, output, binary, bundleDir].filter(existsSync));
  }
  await run(args, 'pnpm tauri');
  if (!check) return;

  const artifacts = [root, binary];
  if (!args.includes('--no-bundle')) {
    const arch = { x86_64: 'x64', aarch64: 'arm64', i686: 'x86', ia32: 'x86' };
    const cpu = triple?.split('-')[0] || process.arch;
    const formats = (option('--bundles', '-b') || 'nsis').split(',');
    if (formats.includes('nsis') || formats.includes('all')) {
      artifacts.push(join(bundleDir, `${productName}_${version}_${arch[cpu] || cpu}-setup.exe`));
    }
  }
  checkIntegrity(artifacts);
}

function option(long, short) {
  const index = args.findIndex(arg => arg === long || arg === short);
  if (index >= 0) return args[index + 1];
  return args.find(arg => arg.startsWith(long + '='))?.slice(long.length + 1);
}

main().catch(error => {
  logError(error.message);
  process.exitCode = 1;
});
