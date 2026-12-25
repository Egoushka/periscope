/** The manifest of the package that carries the runner for one platform; the publish check compares against the same one. */
export const platformManifest = (main, platform, arch) => ({
  name: `${main.name}-${platform}-${arch}`,
  version: main.version,
  description: `The periscope-test runner for ${platform} ${arch}`,
  license: main.license,
  repository: main.repository,
  os: [platform],
  cpu: [arch],
  // The Linux builds link glibc.
  ...(platform === 'linux' ? { libc: ['glibc'] } : {}),
  files: ['periscope-test', 'THIRD-PARTY-NOTICES'],
});
