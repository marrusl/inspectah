# Build Steps That Write to Root's Home Write to /var

In a bootc base image `/root` is a link to `var/roothome`. Anything a
Containerfile `RUN` step writes under root's home, a package manager's
download cache, log or state file included, is image `/var` content.
bootc applies image `/var` only at install, so that content never
reaches a deployed system after an update, and `bootc container lint`
lists every directory of it under `var-tmpfiles` (the lint walks the
build container's live `/var` and reports each entry with no exact-path
tmpfiles.d line).

## What it cost

Measured on a RHEL 9.8 host on 2026-12-16 (`rhel-bootc` 9.9 base): of
the 1346 entries the lint listed for an untouched export, 1328 were the
npm and pip caches the language-package lines left in
`/var/roothome/.npm` (`_cacache`, `_logs`, `_update-notifier-last-checked`)
and `/var/roothome/.cache/pip`, about 61 MB. The base image contributed
none. Read a large `var-tmpfiles` count as "some build step wrote to
root's home" before reading it as a gap in `/var` provisioning.

## The rule for the renderer

Every pip and npm command `render/language_packages.rs` emits, active or
commented out, keeps pip's and npm's own download caches out of `/root`:

- **pip**: `pip install --no-cache-dir ...`. The flag sits on the line a
  reader sees. `ENV PIP_NO_CACHE_DIR=1` was rejected because it persists
  into the deployed system's environment; an inline `PIP_NO_CACHE_DIR=1`
  prefix reads less like a hand-written line. `python3 -m venv` seeds pip
  through `ensurepip`, which already passes `--no-cache-dir`.
- **npm**: `--cache /tmp/npm-cache` on the command (before `--` for
  `npm install -g`) and `&& rm -rf /tmp/npm-cache` at the end of the same
  `RUN`. npm puts `_cacache`, `_logs` and the update-notifier file under
  its cache directory, so all three move. `npm cache clean --force` was
  rejected because it leaves `_logs` and the update-notifier file;
  `rm -rf /root/.npm` was rejected because it depends on `HOME` and
  deletes whatever an earlier layer put there.

`every_pip_and_npm_command_leaves_no_cache_in_root_home` in that file
checks the rendered text of a fixed fixture: the nine install forms this
fixture renders. It is not exhaustive. A new emission path, a new install
command or a new package manager must be added to the fixture, or the
guard does not cover it.

## Not yet covered

- **gem and bundler.** `gem install` and `bundle install` may write a
  spec or compact-index cache under root's home (`~/.local/share/gem`,
  `~/.bundle/cache`). Not measured on a real host; neither has a
  one-flag fix, so it needs a decision before a change.
- **node-gyp.** An npm package with a native addon builds through
  node-gyp, which keeps Node headers in `~/.cache/node-gyp`. The npm
  `--cache` option does not move it. Not measured.
