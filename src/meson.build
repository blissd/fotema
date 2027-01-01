# SPDX-FileCopyrightText: © 2024 David Bliss
#
# SPDX-License-Identifier: GPL-3.0-or-later

fs = import('fs')

global_conf = configuration_data()
global_conf.set_quoted('APP_ID', application_id)
global_conf.set_quoted('PKGDATADIR', pkgdatadir)
global_conf.set_quoted('PROFILE', profile)
global_conf.set_quoted('VERSION', version + version_suffix)
global_conf.set_quoted('GETTEXT_PACKAGE', gettext_package)
global_conf.set_quoted('LOCALEDIR', localedir)
global_conf.set_quoted('I18NDIR', i18ndir)

config = configure_file(
  input: 'config.rs.in',
  output: 'config.rs',
  configuration: global_conf
)
# Copy the config.rs output to the source directory.
run_command(
  'cp',
  meson.project_build_root() / 'src' / 'config.rs',
  meson.project_source_root() / 'src' / 'config.rs',
  check: true
)

cargo_options = [ '--manifest-path', meson.project_source_root() / 'Cargo.toml' ]
cargo_options += [ '--target-dir', meson.project_build_root() / 'src' ]

if get_option('sandboxed')
  # This is the path used by flatpak-cargo-generator in flatpak-builder-tools
  # See https://github.com/flathub/app.fotema.Fotema
  cargo_env = [ 'CARGO_HOME=' + meson.project_source_root() / 'cargo' ]
else
  cargo_env = [ 'CARGO_HOME=' + meson.project_build_root() / 'cargo-home' ]
endif

if get_option('profile') == 'default'
  cargo_options += [ '--release' ]
  rust_target = 'release'
  message('Building in release mode')
else
  rust_target = 'debug'
  message('Building in debug mode')
endif

cargo_build = custom_target(
  'cargo-build',
  build_by_default: true,
  build_always_stale: true,
  output: meson.project_name(),
  console: true,
  install: true,
  install_dir: bindir,
  depends: resources,
  command: [
    'env',
    cargo_env,
    cargo, 'build',
    cargo_options,
    '&&',
    'cp', 'src' / rust_target / meson.project_name(), '@OUTPUT@',
  ]
)

# Run Rust unit tests via `cargo test`. Without this, flatpak-builder's
# `run-tests: true` had nothing to execute: `meson test` ran an empty suite
# and always passed, even when unit tests were failing.
#
# `verbose: true` streams cargo's output to the build log; without it meson
# captures stdout and a failure shows only one line, hiding which test
# failed and why.
test(
  'cargo-test',
  cargo,
  args: ['test', '--workspace'] + cargo_options,
  env: cargo_env,
  timeout: 1800,
  suite: 'rust',
  verbose: true,
)

# Gate clippy in CI: any warning (rustc or clippy) fails the build, keeping
# adopted lints adopted. Reuses cargo_env so the sandboxed flatpak build uses
# the vendored dependency sources. Shares the target dir, so most artifacts
# are reused from the cargo-test run in the same suite.
test(
  'cargo-clippy',
  cargo,
  args: ['clippy', '--workspace'] + cargo_options + ['--', '-D', 'warnings'],
  env: cargo_env,
  timeout: 1800,
  suite: 'rust',
  verbose: true,
)
