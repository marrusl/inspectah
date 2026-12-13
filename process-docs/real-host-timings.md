# Real-host timings

Wall-clock times of the scan, aggregate, refine and export steps from
real-host runs, kept as a history so a slowdown shows up against earlier
rows. How to take a time and what each row needs is in
[Record the times of every run](skills/real-host-validation-runs.md#record-the-times-of-every-run).

| Date | Version or commit | Build | Host | Step | Seconds | Notes |
|---|---|---|---|---|---|---|
| 2026-11-29 | `cf5acd1a` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `scan` | 57 | No drift profile; three small probe packages installed. First scan after a revert, so it includes pulling `rhel9/rhel-bootc:9.8`. The scan printed `Inspected in 13s`. `rpm -Va` alone took 3.2 s. |
| 2026-11-29 | `cf5acd1a` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `scan` | 42 | No drift profile; three small probe packages installed. First scan after a revert, so it includes pulling `rhel10/rhel-bootc:10.2`. The scan printed `Inspected in 7s`. `rpm -Va` alone took 3.0 s. |
| 2026-12-01 | `25b66e48` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `scan` | 34 | Gate B fleet host A: driftify `standard` plus seven recorded extra changes, `--include-unmanaged`, 4 repo sections. Base image already in root's storage. Both test guests scanned at the same time on one Mac. |
| 2026-12-01 | `25b66e48` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `scan` | 34 | Gate B fleet host B: host A's state plus five more changes, same flags and conditions. |
| 2026-12-01 | `v0.9.0-beta.8` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `scan` | 43 | Same host state as the `25b66e48` host A row, scanned right after it. |
| 2026-12-01 | `v0.9.0-beta.8` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `scan` | 45 | Same host state as the `25b66e48` host B row. |
| 2026-12-01 | `25b66e48` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `scan` | 42 | Gate B fleet host A: driftify `standard` plus seven recorded extra changes, `--include-unmanaged`, 4 repo sections. Base image already in root's storage. Both test guests scanned at the same time on one Mac. |
| 2026-12-01 | `25b66e48` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `scan` | 39 | Gate B fleet host B: host A's state plus five more changes, same flags and conditions. |
| 2026-12-01 | `v0.9.0-beta.8` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `scan` | 37 | Same host state as the `25b66e48` host A row, scanned right after it. |
| 2026-12-01 | `v0.9.0-beta.8` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `scan` | 38 | Same host state as the `25b66e48` host B row. |
| 2026-12-01 | `25b66e48` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `aggregate` | 1.6 | 2 hosts (the two scans above). Second run; the first took 2.8. Tarball 12.0 MB, 233 packages and 74 config files merged. |
| 2026-12-01 | `v0.9.0-beta.8` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `aggregate` | 0.24 | 2 hosts, beta.8's own scans. Runs took 0.33 and 0.24. Tarball 0.74 MB, 29 packages and 66 config files merged. |
| 2026-12-01 | `25b66e48` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `aggregate` | 1.5 | 2 hosts. Runs took 1.57 and 1.45. Tarball 12.0 MB, 225 packages and 73 config files merged. |
| 2026-12-01 | `v0.9.0-beta.8` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `aggregate` | 0.26 | 2 hosts, beta.8's own scans. Runs took 0.24 and 0.28. Tarball 0.76 MB, 30 packages and 65 config files merged. |
| 2026-12-01 | `25b66e48` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `refine startup` | 0.37 | The 2-host aggregate above, `--fresh`, to the first `200` from `/api/aggregate/view` (50 ms poll). Two runs, 0.37 and 0.36. |
| 2026-12-01 | `v0.9.0-beta.8` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `refine startup` | 0.19 | beta.8's 2-host aggregate, same method. Two runs, 0.19 and 0.18. |
| 2026-12-01 | `25b66e48` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `refine startup` | 0.31 | Same method. Two runs, both 0.31. |
| 2026-12-01 | `v0.9.0-beta.8` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `refine startup` | 0.13 | Same method. Two runs, both 0.13. |
| 2026-12-01 | `25b66e48` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `refine operation` | 0.22 | `SetInclude` of one package (`expect`) on the 2-host aggregate, `curl` `time_total`. Two runs, 0.22 and 0.21. |
| 2026-12-01 | `v0.9.0-beta.8` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `refine operation` | 0.08 | Same op on beta.8's aggregate. Two runs, both 0.08. |
| 2026-12-01 | `25b66e48` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `refine operation` | 0.17 | Same op. Two runs, 0.17 and 0.18. |
| 2026-12-01 | `v0.9.0-beta.8` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `refine operation` | 0.07 | Same op. Two runs, both 0.07. |
| 2026-12-01 | `25b66e48` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `export download` | 1.26 | Untouched export of the 2-host aggregate, `/api/tarball`, `curl` `time_total`. Two runs, 1.27 and 1.25. Tarball 11.8 MB. |
| 2026-12-01 | `v0.9.0-beta.8` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `export download` | 0.15 | Same request on beta.8's aggregate. Two runs, 0.15 and 0.15. Tarball 0.56 MB. |
| 2026-12-01 | `25b66e48` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `export download` | 1.21 | Same request. Two runs, both 1.21. Tarball 11.8 MB. |
| 2026-12-01 | `v0.9.0-beta.8` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `export download` | 0.14 | Same request on beta.8's aggregate. Two runs, 0.14 and 0.14. Tarball 0.58 MB. |
| 2026-12-04 | `0c3488ac` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `scan` | 52 | No drift, default flags (no `--include-unmanaged`), first scan after a revert; base image already in root's storage. The scan printed `Inspected in 41s`. Both test guests scanned at the same time on one Mac. |
| 2026-12-04 | `0c3488ac` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `scan` | 50 | No drift, second scan with a new hostname. |
| 2026-12-04 | `0c3488ac` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `scan` | 64 | No drift, default flags, first scan after a revert; base image already in root's storage. The scan printed `Inspected in 53s`. |
| 2026-12-04 | `0c3488ac` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `scan` | 31 | No drift, second scan with a new hostname. |
| 2026-12-04 | `0c3488ac` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `scan` | 27 | Gate B re-run, fleet host A: the 2026-12-01 drift (driftify `standard` plus the recorded changes), `--include-unmanaged`. Both guests at once. |
| 2026-12-04 | `0c3488ac` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `scan` | 31 | Gate B re-run, fleet host B. |
| 2026-12-04 | `0c3488ac` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `scan` | 38 | Gate B re-run, fleet host A. |
| 2026-12-04 | `0c3488ac` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `scan` | 53 | Gate B re-run, fleet host B. |
| 2026-12-04 | `0c3488ac` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `aggregate` | 0.41 | 2 hosts, the no-drift scans, no unmanaged payloads. Runs took 0.41 and 0.40. Tarball 0.55 MB, 57 packages and 13 config files merged. |
| 2026-12-04 | `0c3488ac` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `aggregate` | 0.38 | 2 hosts, the no-drift scans. Runs took 0.42 and 0.33. Tarball 0.56 MB, 59 packages and 13 config files merged. |
| 2026-12-04 | `0c3488ac` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `aggregate` | 1.7 | 2 hosts, the drifted scans. Runs took 1.76 and 1.67. Tarball 12.0 MB, now with the cached repo-less RPM. |
| 2026-12-04 | `0c3488ac` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `aggregate` | 1.6 | 2 hosts, the drifted scans. Runs took 1.60 and 1.64. Tarball 12.0 MB. |
| 2026-12-04 | `0c3488ac` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `refine startup` | 0.23 | The no-drift aggregate, `--fresh`, to the first `200` from `/api/aggregate/view` (50 ms poll). Two runs, 0.26 and 0.20. |
| 2026-12-04 | `0c3488ac` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `refine startup` | 0.19 | The no-drift aggregate. Two runs, both 0.19. |
| 2026-12-04 | `0c3488ac` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `refine startup` | 0.37 | The drifted aggregate. Two runs, both 0.37. |
| 2026-12-04 | `0c3488ac` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `refine startup` | 0.34 | The drifted aggregate. Two runs, 0.31 and 0.36. |
| 2026-12-04 | `0c3488ac` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `refine operation` | 0.26 | `SetInclude` of one package (`expect`) on the drifted aggregate, `curl` `time_total`. Two runs, 0.25 and 0.27. |
| 2026-12-04 | `0c3488ac` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `refine operation` | 0.19 | Same op. Two runs, 0.18 and 0.20. |
| 2026-12-04 | `0c3488ac` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `export download` | 0.26 | Untouched export of the no-drift aggregate, `/api/tarball`. Two runs, 0.25 and 0.27. Tarball 0.37 MB. |
| 2026-12-04 | `0c3488ac` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `export download` | 0.20 | Untouched export of the no-drift aggregate. Two runs, 0.20 and 0.19. Tarball 0.38 MB. |
| 2026-12-04 | `0c3488ac` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `export download` | 1.36 | Untouched export of the drifted aggregate. Two runs, 1.39 and 1.34. Tarball 11.8 MB. |
| 2026-12-04 | `0c3488ac` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `export download` | 1.26 | Untouched export of the drifted aggregate. Two runs, 1.27 and 1.25. Tarball 11.8 MB. |
| 2026-12-06 | `65e75707` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `scan` | 79 | driftify `standard`. The scan read its base facts from `rhel9/rhel-bootc:latest`, which was RHEL 9.9, not the guest's 9.8. |
| 2026-12-06 | `65e75707` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `scan` | 112 | driftify `standard` plus the gate B host A changes. Base facts from `rhel10/rhel-bootc:latest`, RHEL 10.3. |
| 2026-12-06 | `65e75707` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `scan` | 78 | Ownership fixture (`testdata/real-host/ownership/apply.sh success` and extras), pass 1. Pass 2 took 80. |
| 2026-12-06 | `65e75707` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `scan` | 49 | Ownership fixture, pass 1. Pass 2 took 50. |
| 2026-12-06 | `65e75707` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `base pull` | 52 | Cold pull of `rhel9/rhel-bootc:latest`. Two pulls, 52 and 75. |
| 2026-12-06 | `65e75707` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `base pull` | 18 | Cold pull of `rhel10/rhel-bootc:latest`. Two pulls, 18 and 24. |
| 2026-12-06 | `65e75707` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `podman build` | 436 | Containerfile from the `standard` scan above, as root, `--network=host`. |
| 2026-12-06 | `65e75707` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `podman build` | 364 | Containerfile from the gate B scan above, as root, `--network=host`. |
| 2026-12-06 | `65e75707` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `podman build` | 192 | Ownership fixture, pass 1. Pass 2, plain scan, took 171. |
| 2026-12-06 | `65e75707` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `podman build` | 154 | Ownership fixture, pass 1. Pass 2, plain scan, took 133. |
| 2026-12-06 | `65e75707` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `podman build` | 140 | Ownership fixture refined export with the package that declares its account only in sysusers.d included. The build failed: on a base whose rpm is older than 4.19 the Containerfile did not create that account. Fixed on main afterwards (the Containerfile now runs `systemd-sysusers` on the package's file). The time is to the failure. |
| 2026-12-06 | `65e75707` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `podman build` | 159 | Same refined export; it built. |
| 2026-12-06 | `65e75707` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `inspectah build` | 206 | `--no-cache`, plain ownership scan. The refined export was not built this way. |
| 2026-12-06 | `65e75707` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `inspectah build` | 161 | `--no-cache`, plain ownership scan. The refined export took 188. |
| 2026-12-06 | `65e75707` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `to-existing-root` | 84 | `bootc install to-existing-root` of the `standard` image, to a booted host. The ownership image took 47. |
| 2026-12-06 | `65e75707` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `to-existing-root` | 49 | Gate B image, same method. The ownership image took 30. |
| 2026-12-06 | `65e75707` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `composefs to-disk` | 25 | `bootc install to-disk --composefs-backend --via-loopback` of the gate B image onto a sparse file. The ownership probe took 18. Read from the disk, not booted. |
| 2026-12-09 | `4f747bf4` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | scan | 50 | driftify `webapp` role profile, `-y --include-unmanaged`. First scan after a revert, so it includes pulling `rhel10/rhel-bootc:latest`. The scan printed `Inspected in 12s`. Run at the same time as the 3-host fleet run on the other guest. |
| 2026-12-09 | `4f747bf4` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | scan | 70 | `run-fleet-test.sh` host 1: driftify `minimal`, the script's flags (`--preserve all --include-unmanaged`, one extra scan path, one home). First scan after a revert, so it includes pulling `rhel9/rhel-bootc:latest`. Printed `Inspected in 17s`. |
| 2026-12-09 | `4f747bf4` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | scan | 31 | Fleet host 2: `standard` on top of host 1's state, same flags, image already pulled. Printed `Inspected in 18s`. |
| 2026-12-09 | `4f747bf4` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | scan | 40 | Fleet host 3: `kitchen-sink` on top of host 2's state, same flags. Printed `Inspected in 28s`. |
| 2026-12-09 | `4f747bf4` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | aggregate | 2 | 3 hosts (the three scans above). From the tarball timestamps, so to the second only; the timing wrapper failed to log this step. Tarball 14.2 MB, 353 packages, 106 config files and 22 services merged. |
| 2026-12-09 | `v0.9.1-beta.1` | release, Homebrew | macOS 27.2, arm64, 12 CPU, 36 GB | refine startup | 0.33 | The `webapp` single-host scan above, to the first `200` from `/api/snapshot/sections` (100 ms poll), on the Mac rather than a guest. |
| 2026-12-09 | `v0.9.1-beta.1` | release, Homebrew | macOS 27.2, arm64, 12 CPU, 36 GB | refine startup | 0.80 | The 3-host aggregate above, same method. |
| 2026-12-11 | `7c24f532` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `scan` | 105 | No drift profile; timezone set to a non-default zone. First scan after a revert, so it includes pulling `rhel9/rhel-bootc:latest`. Printed `Inspected in 53s`. Run at the same time as the RHEL 10.2 scan on one Mac. |
| 2026-12-11 | `7c24f532` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `scan` | 60 | Same method, including the pull of `rhel10/rhel-bootc:latest`. Printed `Inspected in 26s`. |
| 2026-12-11 | `7c24f532` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `scan` | 19 | Second scan, timezone set to UTC, base image already in root's storage. Printed `Inspected in 6s`. |
| 2026-12-11 | `7c24f532` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `podman build` | 116 | Containerfile from the first scan above, as root, `--network=host`. Run at the same time as the RHEL 10.2 build. |
| 2026-12-11 | `7c24f532` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `podman build` | 86 | Same method. |
| 2026-12-12 | `07a2400e` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `scan` | 136 | No drift profile; binutils, rpm-build and strace installed, one local probe RPM with an ELF under `/opt`, an unowned ELF and a venv with one ELF extension under `/opt`. `--inspect-only`. First scan after a revert, so it includes pulling `rhel9/rhel-bootc:latest`. Printed `Inspected in 55s`. |
| 2026-12-12 | `18e45ee0` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `scan` | 61 | Same host and flags, base image already in root's storage. Printed `Inspected in 48s`. The ELF walk's owned-set query adds one `rpm` call. |
| 2026-12-12 | `07a2400e` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `scan` | 60 | Same host and flags as the row above, rerun with the image cached, for comparison. |
| 2026-12-13 | `d08cc9ab` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `scan` | 97 | Clean `New-Oct26` snapshot, no drift. `--inspect-only --include-unmanaged`. First scan after a revert: pulls `rhel9/rhel-bootc:latest` and builds the cold dnf cache. Printed `Inspected in 53s`. Both test guests scanned at the same time on one Mac. |
| 2026-12-13 | `65983f3f` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `scan` | 22 | Same host and flags, right after the row above, image and dnf cache warm. Printed `Inspected in 9s`. |
| 2026-12-13 | `65983f3f` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `scan` | 13 | Same host with the rpm database moved aside: no rpm or dnf command runs and five inspectors fail. Printed `Inspected in 0s`. |
| 2026-12-13 | `d08cc9ab` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `scan` | 58 | Clean `New-Oct26` snapshot, no drift. `--inspect-only --include-unmanaged`. First scan after a revert, so it includes pulling `rhel10/rhel-bootc:latest`. Printed `Inspected in 25s`. |
| 2026-12-13 | `65983f3f` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `scan` | 20 | Same host and flags, image already in root's storage. Printed `Inspected in 8s`. |
| 2026-12-13 | `65983f3f` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `scan` | 13 | Same host with the rpm database moved aside, as on RHEL 9.8. |
| 2026-12-13 | `8171e2c8` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `scan` | 101 | Clean `New-Oct26` snapshot plus 12 planted unowned files and links under `/usr` and `/usr/local`, and one fake dist-info in a new `python3.99` directory. `--inspect-only --include-unmanaged`. First scan after a revert: pulls `rhel9/rhel-bootc:latest` and builds the cold dnf cache. Printed `Inspected in 55s`. Both test guests scanned at the same time on one Mac. |
| 2026-12-13 | `8171e2c8` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `scan` | 61 | Same plants and flags as the row above. First scan after a revert, so it includes pulling `rhel10/rhel-bootc:latest`. Printed `Inspected in 28s`. |
