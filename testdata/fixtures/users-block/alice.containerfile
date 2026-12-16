# === Users and Groups ===
# Local user delivery is set to Image, which is for testing,
# not recommended for production. Local users the base and packages lack are
# created here, and the kickstart and blueprint create them at provisioning.
# /etc/passwd and /etc/group are machine-local: a host that changed either
# keeps its own copy on update, so a later image cannot change these users.
# New groups use the host's gid when one is fixed, so files owned by number still match.
# useradd -G writes only /etc/group, so a base group is copied there first.
RUN groupadd -g 1001 appgrp
RUN grep -q '^wheel:' /etc/group || grep '^wheel:' /usr/lib/group >> /etc/group
RUN useradd -M -u 1001 -g appgrp -G wheel -s '/bin/bash' -d '/home/alice' alice
# Home directories are created at boot by systemd-tmpfiles, not in the image.
# tmpfiles resets their owner and mode on every boot; to change that on one
# host, put a file named inspectah-users.conf in /etc/tmpfiles.d/.
RUN printf '%s\n' 'd /var/home/alice 0700 alice appgrp -' > /usr/lib/tmpfiles.d/inspectah-users.conf
# SSH keys are not part of this image. Provision them at install time with
# kickstart (sshkey --username=<user>), cloud-init, or a systemd credential.
# alice had 2 keys in /home/alice/.ssh/authorized_keys on the host.
