#!/bin/bash
# Plants one case group of the carried-file ownership real-host checks
# (spec process-docs/specs/implemented/2026-11-25-carried-file-ownership.md,
# § 10.2) on a RHEL 9 or RHEL 10 test host. driftify has none of these
# cases, so this script is the whole drift. Run as root from a directory
# holding this script and the two fixture RPMs built from rpms/*.spec:
#
#   sudo ./apply.sh <group>
#
# Groups, one per scan and build, so a build meant to stop does not stop
# the others:
#
#   success       R1 to R6, R12, R18, the ACL and capability plants, and
#                 a carried directory below bind's /etc/named
#   image-switch  R7: a tmpfiles.d line naming the local user appuser
#   r10-uid       R10: a carried package creates appuser at another uid
#   r10-name      R10: a system account whose name the base holds at
#                 another id
#   r10-gid       R10: a system group whose gid the base holds
#   sysusers      R17, R19: system accounts whose uid and gid differ, one
#                 declared without a pin by the fixture package, one
#                 declared by no package
#
# Revert the host to its clean snapshot before each group: the groups
# overlap on account names.
set -euo pipefail

# appsvc and appgrp in the success group. The spec's own example ids,
# 985 and 990, are taken in both rhel-bootc bases (measured 2026-11-26:
# gid 985 is systemd-coredump on 9.8 and yggdrasil on 10.2, gid 990 is
# systemd-network on both), so a build at those ids stops in the
# accounts block. r10-gid uses 985 on purpose.
readonly APPSVC_ID=975
readonly APPGRP_ID=970
readonly TAKEN_GID=985
readonly APPUSER_ID=1001
readonly ORPHAN_UID=4242
readonly ORPHAN_GID=4343
# A name both bases keep in /usr/lib/passwd and /usr/lib/group, absent
# on the clean hosts, and an id for it that neither base uses.
readonly BASE_NAME=etcd
readonly BASE_NAME_HOST_ID=965
# The sysusers group: appsvc and appwork each have a gid other than their
# uid, so a booted host that takes the gid from the uid shows it.
readonly SYSUSERS_APPSVC_GID=974
readonly APPWORK_UID=973
readonly APPWORK_GID=972

# Where the scan looks for cached RPMs, so a package installed from a
# local file is carried as a repo-less install.
readonly RPM_CACHE=/var/cache/dnf/local/packages

here=$(cd "$(dirname "$0")" && pwd)

die() { echo "apply.sh: $*" >&2; exit 1; }

# Install a fixture RPM from this directory and leave a copy where the
# scan finds cached RPMs.
install_fixture_rpm() {
    local rpm
    rpm=$(ls "$here"/"$1"-*.noarch.rpm 2>/dev/null | head -n 1)
    [ -n "$rpm" ] || die "no $1 RPM next to apply.sh"
    mkdir -p "$RPM_CACHE"
    cp "$rpm" "$RPM_CACHE/"
    dnf install -y -q "$rpm"
}

# Stop unless account database $1 holds $2 at id $3. An earlier run of
# the same group leaves its accounts behind; one at another id would
# change what the case tests.
require_id() {
    local db=$1 name=$2 id=$3 found
    found=$(getent "$db" "$name" | cut -d: -f3)
    [ "$found" = "$id" ] || die "$db $name is at ${found:-no id}, not $id"
}

# A system group at one id, created when absent.
system_group() {
    local name=$1 id=$2
    getent group "$name" >/dev/null || groupadd -r -g "$id" "$name"
    require_id group "$name" "$id"
}

# A system user at uid $2 and its same-named primary group at gid $3,
# which defaults to the uid.
system_account() {
    local name=$1 id=$2 gid=${3:-$2}
    system_group "$name" "$gid"
    getent passwd "$name" >/dev/null ||
        useradd -r -u "$id" -g "$name" -M -d / -s /sbin/nologin "$name"
    require_id passwd "$name" "$id"
}

# Append a marker comment to a config file once, so the scan sees it as
# modified however many times the group runs.
mark_modified() {
    local marker='# inspectah real-host: modified'
    grep -qxF "$marker" "$1" || printf '%s\n' "$marker" >> "$1"
}

# A file with exact content, owner, group and mode.
plant() {
    local path=$1 owner=$2 mode=$3 content=$4
    mkdir -p "$(dirname "$path")"
    printf '%s\n' "$content" > "$path"
    chown "$owner" "$path"
    chmod "$mode" "$path"
}

# A local user in the users inspector's range, with its own group.
local_appuser() {
    getent passwd appuser >/dev/null ||
        useradd -m -u "$APPUSER_ID" -U appuser
    require_id passwd appuser "$APPUSER_ID"
    require_id group appuser "$APPUSER_ID"
}

group_success() {
    # R1, T1: bind's config, modified so the scan carries it, at the
    # package's 0640 root:named.
    dnf install -y -q bind
    mark_modified /etc/named.conf
    chown root:named /etc/named.conf
    chmod 0640 /etc/named.conf

    # R2, R12, T2, T17: appsvc at a fixed id, declared without a pin by
    # the fixture package, owning an /etc directory and a 0600 file.
    system_group appgrp "$APPGRP_ID"
    system_account appsvc "$APPSVC_ID"
    install_fixture_rpm inspectah-test-appsvc
    mkdir -p /etc/appsvc
    chown appsvc:appsvc /etc/appsvc
    chmod 0750 /etc/appsvc
    plant /etc/appsvc/secret.conf appsvc:appsvc 0600 'setting = 1'

    # Directory block: a carried directory below bind's /etc/named, so
    # the block reaches /etc/named as an ancestor and the check that it
    # keeps bind's 0750 root:named does not pass trivially.
    mkdir -p /etc/named/t21b
    plant /etc/named/t21b/zone.conf appsvc:appsvc 0640 'zone = 1'
    chown appsvc:appsvc /etc/named/t21b
    chmod 0700 /etc/named/t21b

    # R4, T3: a modified RPM config at 0600 root:root.
    mark_modified /etc/ssh/sshd_config
    chmod 0600 /etc/ssh/sshd_config

    # R3: /etc/sudoers.d is 0750 on the host and already holds the
    # clean snapshot's own drop-in, so it is carried as it stands.

    # R5, T6: setuid helper owned by two system accounts.
    plant /opt/app/bin/helper appsvc:appgrp 4750 '#!/bin/sh
echo helper'

    # R6, T5: an orphan owner with a system group, setuid set.
    plant /opt/app/bin/orphan "$ORPHAN_UID":appgrp 4750 '#!/bin/sh
echo orphan'

    # R6, T30: a file with no owner read bit.
    plant /opt/app/etc/sealed root:root 0040 'sealed = 1'

    # T32: a setgid directory whose group falls back to root.
    mkdir -p /opt/app/lost
    plant /opt/app/lost/f root:root 0644 'lost = 1'
    chown root:"$ORPHAN_GID" /opt/app/lost
    chmod 2770 /opt/app/lost

    # R18, T20: unmanaged links owned by appsvc, to a base /etc file, to
    # a relative carried file, and to nothing.
    plant /opt/app/lib/x appsvc:appgrp 0640 'x = 1'
    mkdir -p /opt/app/links
    ln -sfn /etc/crontab /opt/app/links/crontab
    ln -sfn ../lib/x /opt/app/links/rel
    ln -sfn /opt/app/nowhere /opt/app/links/missing
    chown -h appsvc:appsvc /opt/app/links/crontab /opt/app/links/rel \
        /opt/app/links/missing

    # R12, T10, T18: a /var parent and leaf owned by appsvc. The /var
    # walk skips empty directories, so the leaf holds a file.
    mkdir -p /var/lib/app/data
    plant /var/lib/app/data/state appsvc:appsvc 0600 'state = 1'
    chown appsvc:appsvc /var/lib/app /var/lib/app/data
    chmod 0750 /var/lib/app
    chmod 0700 /var/lib/app/data

    # Controller check 2a: one ACL and one file capability. RHEL 10
    # does not install getfacl by default.
    rpm -q acl >/dev/null || dnf install -y -q acl
    plant /etc/inspectah-acl.conf root:root 0640 'acl = 1'
    setfacl -m u:nobody:r /etc/inspectah-acl.conf
    cp /usr/bin/true /usr/local/bin/inspectah-capable
    setcap cap_net_raw=ep /usr/local/bin/inspectah-capable
}

group_image_switch() {
    # R7, T11: a tmpfiles.d line naming the local user appuser. Export
    # with the users section switched to Image.
    local_appuser
    plant /etc/tmpfiles.d/inspectah-appuser.conf root:root 0644 \
        'd /var/lib/appuser-data 0750 appuser appuser -'
    systemd-tmpfiles --create /etc/tmpfiles.d/inspectah-appuser.conf
    plant /var/lib/appuser-data/state appuser:appuser 0600 'state = 1'
}

group_r10_uid() {
    # R10, T33: local appuser at 1001 owns a carried file; the fixture
    # package's %pre finds appuser present here and does nothing, but in
    # the image it creates appuser at 1500.
    local_appuser
    plant /opt/appuser/report.sh appuser:appuser 0750 '#!/bin/sh
echo report'
    install_fixture_rpm inspectah-test-appuser
}

group_r10_name() {
    # R10: a system account the base holds under the same name at
    # another id.
    system_account "$BASE_NAME" "$BASE_NAME_HOST_ID"
    plant /etc/inspectah-r10-name.conf "$BASE_NAME:$BASE_NAME" 0640 'name = 1'
}

group_r10_gid() {
    # R10, T34: a system group at a gid the base already uses.
    system_account appsvc "$TAKEN_GID"
    mkdir -p /etc/appsvc
    chown appsvc:appsvc /etc/appsvc
    chmod 0750 /etc/appsvc
    plant /etc/appsvc/secret.conf appsvc:appsvc 0600 'setting = 1'
}

group_sysusers() {
    # R17, R19: installed on a booted host whose /etc/passwd lacks them,
    # appsvc must come back at its uid and gid through the override of
    # the fixture package's file, and appwork through the export's own
    # sysusers.d line.
    system_account appsvc "$APPSVC_ID" "$SYSUSERS_APPSVC_GID"
    install_fixture_rpm inspectah-test-appsvc
    mkdir -p /etc/appsvc
    chown appsvc:appsvc /etc/appsvc
    chmod 0750 /etc/appsvc
    plant /etc/appsvc/secret.conf appsvc:appsvc 0600 'setting = 1'
    system_account appwork "$APPWORK_UID" "$APPWORK_GID"
    plant /etc/inspectah-appwork.conf appwork:appwork 0640 'work = 1'
}

[ "$(id -u)" -eq 0 ] || die "run as root"
case "${1:-}" in
    success) group_success ;;
    image-switch) group_image_switch ;;
    r10-uid) group_r10_uid ;;
    r10-name) group_r10_name ;;
    r10-gid) group_r10_gid ;;
    sysusers) group_sysusers ;;
    *) die "usage: apply.sh success|image-switch|r10-uid|r10-name|r10-gid|sysusers" ;;
esac
echo "apply.sh: group ${1} applied"
