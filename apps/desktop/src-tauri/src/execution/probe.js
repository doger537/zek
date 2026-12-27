// Shared, fixed runtime checks. Run before reading project data or executing npm.
async function checkIsolation({ memory, pids, workNoexec }) {
  const fs = require('node:fs');
  const os = require('node:os');
  const net = require('node:net');
  const results = [];
  const check = (name, test) => {
    let passed = false;
    try { passed = test() === true; } catch {}
    results.push({ name, passed });
  };
  const read = (path) => fs.readFileSync(path, 'utf8').trim();
  const status = read('/proc/self/status');
  const mounts = read('/proc/self/mountinfo').split('\n').map((line) => {
    const [mount, filesystem] = line.split(' - ', 2);
    const fields = mount.split(' ');
    return { path: fields[4], options: fields[5]?.split(','), type: filesystem?.split(' ')[0] };
  });
  check('unprivileged_user', () => process.getuid() === 65534 && process.getgid() === 65534);
  check('no_capabilities', () => ['CapInh', 'CapPrm', 'CapEff', 'CapBnd', 'CapAmb'].every((name) => new RegExp(`^${name}:\\s+0+$`, 'm').test(status)));
  check('no_new_privileges', () => /^NoNewPrivs:\s+1$/m.test(status));
  check('seccomp', () => /^Seccomp:\s+2$/m.test(status));
  check('readonly_root', () => {
    if (!mounts.find((mount) => mount.path === '/')?.options?.includes('ro')) return false;
    try {
      fs.writeFileSync('/las-isolation-probe', 'unexpected');
      return false;
    } catch (error) {
      return ['EROFS', 'EACCES', 'EPERM'].includes(error.code);
    }
  });
  check('scratch_writable', () => {
    for (const directory of ['/work', '/tmp']) {
      const mount = mounts.find((mount) => mount.path === directory);
      if (mount?.type !== 'tmpfs' || !['rw', 'nosuid', 'nodev'].every((option) => mount.options?.includes(option))) return false;
      if (mount.options.includes('noexec') !== (directory === '/tmp' || workNoexec)) return false;
      const path = `${directory}/las-probe`;
      fs.writeFileSync(path, 'probe');
      if (read(path) !== 'probe') return false;
      fs.unlinkSync(path);
    }
    return true;
  });
  check('no_host_paths', () => ['/host', '/workspace', '/var/run/docker.sock', '/run/docker.sock', '/root/.ssh', '/root/.docker'].every((path) => !fs.existsSync(path)));
  check('no_inherited_secrets', () => Object.keys(process.env).every((name) => ['PATH', 'NODE_VERSION', 'YARN_VERSION', 'LANG', 'HOME', 'HOSTNAME'].includes(name)));
  check('network_interfaces', () => Object.keys(os.networkInterfaces()).every((name) => name === 'lo'));
  check('memory_limit', () => {
    const size = Number(read('/sys/fs/cgroup/memory.max'));
    return size > 0 && size <= memory && read('/sys/fs/cgroup/memory.swap.max') === '0';
  });
  check('pid_limit', () => {
    const count = Number(read('/sys/fs/cgroup/pids.max'));
    return count > 0 && count <= pids;
  });
  check('cpu_limit', () => {
    const [quota, period] = read('/sys/fs/cgroup/cpu.max').split(/\s+/).map(Number);
    return quota > 0 && period > 0 && quota / period <= 1;
  });
  const egressBlocked = await new Promise((resolve) => {
    const socket = net.createConnection({ host: '192.0.2.1', port: 9 });
    const finish = (passed) => { socket.destroy(); resolve(passed); };
    socket.setTimeout(1500, () => finish(false));
    socket.once('connect', () => finish(false));
    socket.once('error', (error) => finish(['ENETUNREACH', 'EHOSTUNREACH', 'EACCES', 'EPERM'].includes(error.code)));
  });
  results.push({ name: 'network_egress', passed: egressBlocked });
  return results;
}
