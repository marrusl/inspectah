# Real-host timings

Wall-clock times of the scan, aggregate, refine and export steps from
real-host runs, kept as a history so a slowdown shows up against earlier
rows. How to take a time and what each row needs is in
[Record the times of every run](skills/real-host-validation-runs.md#record-the-times-of-every-run).

| Date | Version or commit | Build | Host | Step | Seconds | Notes |
|---|---|---|---|---|---|---|
| 2026-11-29 | `cf5acd1a` | release, aarch64 musl | RHEL 9.8, aarch64, 4 vCPU, 8 GB | `scan` | 57 | No drift profile; three small probe packages installed. First scan after a revert, so it includes pulling `rhel9/rhel-bootc:9.8`. The scan printed `Inspected in 13s`. `rpm -Va` alone took 3.2 s. |
| 2026-11-29 | `cf5acd1a` | release, aarch64 musl | RHEL 10.2, aarch64, 4 vCPU, 8 GB | `scan` | 42 | No drift profile; three small probe packages installed. First scan after a revert, so it includes pulling `rhel10/rhel-bootc:10.2`. The scan printed `Inspected in 7s`. `rpm -Va` alone took 3.0 s. |
