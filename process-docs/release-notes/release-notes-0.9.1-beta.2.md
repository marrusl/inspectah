# Release Notes: v0.9.1-beta.2

## What's new in v0.9.1-beta.2

**Re-scan your hosts and aggregate fleets again.** The snapshot schema is now
39, and snapshots, saved refine sessions and aggregates from earlier releases do
not load.

This release makes kernel arguments a decision you can make in refine, on a
single host and across a fleet, and stops carrying arguments that name a host's
own disks. Tarballs are read by one rule in refine, aggregate and build, and
symlinks inside copied directories now survive a build on a Mac. Secrets the
scan missed are redacted, and the host's timezone reaches the image. Refine
tells you when a change was refused, when its server has gone, and whether your
changes are saved.

### Breaking changes

inspectah has no backwards-compatibility promise before 1.0. Each item below
means: re-scan the host, and aggregate again for a fleet.

- **Snapshot schema 39.** Every snapshot now records its kernel arguments as
  rows, each with a decision, the value it ships and the order they appear in. A
  schema 38 snapshot, and a refine session or aggregate made from one, no longer
  loads. `/api/aggregate/view` no longer sends a `kernel_arguments` list: each
  fleet argument is a System Tuning item with its values as variants.
- **Java keystores, PuTTY keys and NSS key databases are withheld.** With
  `--include-unmanaged`, a JKS or JCEKS keystore, a PuTTY `.ppk` key or an NSS
  `key4.db` or `key3.db` was copied into the export and the image. Each is now
  recognized by its content and withheld, also under `--no-redaction`, and an
  NSS key database's `-wal`, `-shm` and `-journal` files go with it. Supply them
  at deploy time. NSS certificate databases still ship.
- **A language package pin names the version.** One environment can hold two
  versions of a package, such as the system gems `rake 13.1.0` and `rake 12.3.3`,
  but a refine pin named the package alone, so it could reach the other version.
  A pin now names the package and its version, and fleet refine's package
  comparison lists every version a host holds. A saved refine session holding a
  package pin no longer resumes.
- **Refine, aggregate and build read a tarball by one rule.** All three need one
  top directory holding one `inspection-snapshot.json`, refuse a path that
  appears twice, and accept links only under `base-links/`. A tarball may hold
  up to 590.1 MiB uncompressed, 10,000 members (tar long-name records count) and
  256 MiB per member; build had no limit, and aggregate bounded only its payload
  reads. `aggregate` skips an invalid input but stops on one over a limit.
- **Symlinks in a copied directory travel in `unmanaged-links.tar`.** A symlink
  below a directory the Containerfile copies whole is now unpacked by
  `ADD unmanaged-links.tar /` and listed in `unmanaged-links.txt`, both beside
  the Containerfile. podman on a Mac dropped such a link when its target did not
  exist on the Mac. A tarball holding a link under `unmanaged/` is refused. An
  extracted tarball still builds with a plain `podman build`.

### Refine

- **Refine edits kernel arguments.** On a single host, System Tuning lists each
  argument on the host's command line, with a switch to leave it out of the
  kargs.d file and an editor for a new value, such as `hugepages=8 hugepages=1500`.
  In a fleet, each argument is a row: its switch leaves it out, its values show
  each one whole with the hosts that hold it, and you can choose one or type a
  new value, such as `hugepages=4096`.
- **Back and Forward move between sections.** On a single host and a fleet, the
  browser's Back and Forward buttons return to the sections opened before, and
  focus lands in the section as a sidebar click puts it. Each section has its
  own address, such as `#units`, so a reload or a pasted link opens that section.
- **Refine tells you what happened to your changes.** A change the server
  refused now shows "Change not applied" with the reason, where it used to snap
  back silently. The toolbar shows "Changes saved" in wide windows, or "Not
  saved" at any width while saving fails, with an alert giving the path and the
  error, and refine warns at launch when it cannot write the session file beside
  the tarball. On stop, it says where the changes are saved or that the latest
  were not.
- **Refine says when its server stops answering.** The page checks the server
  every 10 seconds while the tab is visible. When no answer comes within 5
  seconds, for example after refine was stopped or the machine slept, a dialog
  says so; closing it leaves a warning banner and the findings readable. Changes
  pause until the server answers, then until the page is reloaded, since it may
  hold another scan.
- **Filter packages by repo.** Click a repo's name above the package list to
  show only its packages, and the groups with a member from it. Click it again,
  or choose Show all repos, to list every repo. The filter and the package
  search apply together.
- **Exclude all stays in its section.** Exclude all on Systemd units, Scheduled
  Tasks or Containers excluded the rows of all three, and on Non-RPM Software,
  Language Packages or Unmanaged Files excluded all three as well. It now
  excludes only the section it was chosen on, and one that would change nothing
  is refused and records no step, so the next Undo reverts your last real
  change.
- **Uploads, exports and the sidebar.** A failed batch RPM upload now stays open
  listing each failed file with the server's reason, ready to retry or remove.
  Exports are saved as `inspectah-<hostname>-refined.tar.gz`, with the fleet's
  label in fleet review, instead of one name for every host. Secrets and
  Subscription are hidden until they show their data, so the sidebar has 7
  groups and the number keys jump to 1 through 7. Refine's RPM upload limit
  drops from 500 MiB to 256 MiB to match the tarball limit.
- **Colour, contrast and screen readers.** A config file's Unowned label is now
  purple and Orphaned orange, with Modified still blue and review still red.
  Third-party repo names are readable at 7:1 contrast on the light theme, and
  a repo the scan could not identify reads "Unknown repository" and sorts last.
  The page has a hidden top-level heading. Kernel & Boot, Security & Access
  Control and Non-RPM Software no longer show a false 0, and Network and Storage
  show a plain grey badge. Exclude all results and the Repositories conflicts
  message are read after the screen reader finishes what it is saying. The `?`
  shortcut list now matches the keys.
- **Smaller refine fixes.** A long kernel command line with a non-ASCII
  character no longer breaks every later request. Edited fleet variants keep one
  order in exports. A stale-generation error names its numbers the right way
  round. A corrupt or truncated tarball answers 400 naming the problem, instead
  of a server error. Ctrl-C always stops `inspectah refine`: the first waits at
  most 5 seconds for open requests, and a second exits at once.

### Kernel arguments and the Containerfile

- **Arguments that name the host's hardware are no longer carried.** Arguments
  such as `rd.md.uuid`, `rd.luks.name`, `boot` or `rd.zfcp` made every host
  built from a RAID, LUKS or s390 host's image look for that host's devices.
  They are now left out; pass any the target needs with
  `bootc install to-disk --karg`. A single host's audit report still shows them.
  See
  [Kernel arguments left out](https://github.com/marrusl/inspectah/blob/main/docs/reference/output-artifacts.md#kernel-arguments-left-out).
- **Kernel arguments are written in a canonical spelling.** Each kargs.d entry
  is spelled so the kernel reads it back as the host had it, so `audit="1` is
  written `audit=1`. A repeated argument is left out whole when one of its
  occurrences is redacted or cannot be written. The `/etc/default/grub` advisory
  compares the file with these entries. A fleet keeps the hosts' order of
  interleaved arguments, such as `hugepagesz=1G hugepages=4 hugepagesz=2M
  hugepages=1500`.
- **The host's timezone reaches the image.** The Containerfile links
  `/etc/localtime` to the host's zone, such as `America/Chicago`, so a migrated
  host no longer silently runs at the base image's UTC. A host on UTC gets no
  line. The audit report and refine's Kernel & Boot section show the zone the
  image gets.
- **Symlink targets are exported exactly as the host holds them.** Some targets
  were shortened, so `file/.` became `file` and `//` became `/`, which could
  turn a broken link into a working one in the image. Every target is now kept
  byte for byte.
- **System gems are listed, not given a Gemfile recipe.** The commented block
  copied a `Gemfile` and `Gemfile.lock` that the scan never collects, so
  uncommenting it failed the build. It now lists the gems in a commented
  `gem install`, as system Python packages are listed in a commented
  `pip install`. Default gems are left out, and a gem whose version
  `gem install` cannot take is named in a comment.
- **Smaller Containerfile fixes.** A venv's commented `pip install` no longer
  pins its own pip, since a new venv brings its own. The EPEL alternative uses
  the target base image's release, not the source host's, and is left out when
  the scan recorded no base image. No false python3, nodejs or rubygems warning
  appears above venv steps when the base image ships them, and a versioned
  package such as `python3.11` no longer stands in for a missing `python3`.
  Generated text drops the em dash, so `inspectah build --dry-run` now prints
  `Dry run, would execute:`.

### Accounts

- **No false system account edits on RHEL 10.** Every RHEL 10 export copied
  `sssd` and `sshd` into `/etc/passwd` and ran `usermod` on them, although
  neither was changed by hand. A home that differs only by a trailing `/` now
  matches, and an account a package in the image creates is no longer compared.
- **A kept password hash ships only when chosen.** On a scan taken with
  `--preserve password-hashes`, refine showed "No password" while the kickstart,
  blueprint and Image Containerfile still wrote the hash. A kept hash now starts
  at "Keep existing password", and the export writes a hash only for Keep or Set
  new password.

### Scan and tarballs

- **A scan no longer creates an rpm database on the host.** On a host whose rpm
  database was missing, the scan's rpm and dnf commands made rpm create an
  empty one. The scan now checks first and, when the database is missing, runs
  no rpm or dnf command and warns that packages, file ownership and verification
  are unknown.
- **A failed RPM query no longer reports RPM-installed software as unmanaged.**
  With an unreadable RPM database, `--include-unmanaged` listed every file under
  `/usr`, and every packaged file under `/opt`, `/srv` and `/usr/local`, as
  unmanaged, and every system Python package and gem as a pip or gem install.
  These scans are now skipped with a warning. Storage warns when it cannot check
  which `/var` directories a package creates.
- **RPM-installed programs are no longer listed as non-RPM software.** On a host
  with binutils, every ELF file under `/opt`, `/srv`, `/usr/local` and
  `/var/www` was reported as hand-installed. RPM-owned files are now skipped
  unopened, also through a symlinked or bind-mounted directory.
- **Each package and file is listed once.** Every installed version of a system
  gem is listed, where the scan kept only the first. A system Python package
  reached by two directory names is listed once, and a venv whose `lib64` links
  to its `lib` is walked once. Unmanaged `/usr` files are typed by their
  content, not their name. Stock network-scripts files such as
  `readme-ifcfg-rh.txt` and backups NetworkManager ignores are no longer listed
  as connections. at jobs are counted and shown as queued, each with its own
  command, and the stock `/var/spool/at/spool` directory is no longer listed.
- **Hidden characters in host values are escaped or flagged.** A bidirectional
  override, zero-width space or similar character could make a comment, report
  or file read differently from what it holds. Comments, the HTML and Markdown
  audit reports and `inspectah-users.toml` now write them as escapes, and a
  Containerfile instruction or kickstart `/etc/hosts` or `sshkey` line keeps its
  value under a `# NOTE:` and a scan warning.
- **A tarball over the read limits is refused when written.** A scan, aggregate
  or refine export that would hold more than 590.1 MiB uncompressed, 10,000
  members or 256 MiB in one file now fails, naming the limit, instead of writing
  one that cannot be read back. Refine answers 400 and leaves no tarball. For an
  unmanaged file over 256 MiB, re-scan with `--exclude-path`.
- **A tarball repacked with macOS `tar` loads and builds.** Refine, aggregate
  and `inspectah build` skip the `._` AppleDouble and `.DS_Store` members macOS
  `tar` adds, so they no longer reach the image, where `bootc container lint`
  failed on them. `inspectah build` also now builds a scan that holds symlinks
  with an absolute or `..` target.
- **A FIFO in a tmpfiles.d directory no longer hangs the scan.**

### CLI messages

- **The scan's containers line counts defined workloads.** `inspectah scan`
  reported "none found" when quadlet units or compose files were present but
  nothing was running. It now counts quadlet units, compose files, running
  containers and Flatpak apps.
- **`scan --inspect-only -o <dir>` writes into the directory.** Given an
  existing directory or a path ending in `/`, the scan writes
  `inspection-snapshot.json` inside it, as `--help` says, instead of running the
  whole scan and failing with `Is a directory`.
- **`inspectah build` says more.** `--keep-context` prints
  `Build context kept at <path>` on stderr, also when the build stops with an
  error. `--dry-run` no longer prints a `cd` into a build context that was
  already removed, and says that `--keep-context` keeps it.
- **Smaller message fixes.** `scan -v` sub-steps in plain output show their own
  count, or "done", instead of repeating the previous step's. `inspectah
  aggregate` warns once about an unreadable input, and names its output
  `aggregate-<timestamp>.tar.gz` where it used to say `aggregate` twice.

### Security

- **iSCSI and CIFS root passwords are redacted.** CHAP credentials in a
  `netroot=iscsi:` or `root=iscsi:` argument, in either direction, and a
  `cifspass=` password reached the snapshot from the kernel command line,
  `/etc/default/grub` and other config files, and kargs.d carried `netroot` and
  `cifspass` into the image. Their whole value is now redacted; `netroot` and
  `cifspass` are left out of kargs.d and listed for
  `bootc install to-disk --karg`. Change any password an earlier scan exported.
- **GitHub tokens are redacted under any key.** A token under a key inspectah did
  not know, such as `github_pat = ghp_...`, reached the snapshot and the exported
  config file, and so the image, while `secrets-review.md` listed the file as
  handled. A token starting `ghp_`, `gho_`, `ghu_`, `ghs_`, `ghr_` or
  `github_pat_` is now redacted and listed in the review, including in comments,
  package manifests, `/etc/hosts` lines and Flatpak remote URLs. Revoke any
  token an earlier scan exported.

### Schema version

Schema version is **39**, up from 38 in v0.9.1-beta.1. Earlier snapshots do not
load.

### Binaries

Pre-built binaries for 3 platforms:
- `inspectah-darwin-arm64` -- macOS on Apple Silicon
- `inspectah-linux-arm64-bin` -- Linux on ARM64 (static musl binary)
- `inspectah-linux-amd64` -- Linux on x86_64 (static musl binary)

**Full changelog:** https://github.com/marrusl/inspectah/compare/v0.9.1-beta.1...v0.9.1-beta.2
