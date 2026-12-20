#!/bin/sh
# Rebuilds the fixture RPMs. Run it in a UBI 9 container with this
# directory mounted at /fixture (see README); it writes the three RPMs
# here and prints what rpm reads from each.
set -eu
dnf -y -q install rpm-build >/dev/null
rpm -q rpm-build
mkdir -p /root/rpmbuild/SOURCES /root/rpmbuild/SPECS
cp /fixture/inspectah-fixture.txt /root/rpmbuild/SOURCES/
cp /fixture/inspectah-fixture.spec /root/rpmbuild/SPECS/
# A fixed build time and host, so a rebuild differs only where rpm-build does.
export SOURCE_DATE_EPOCH=1797724800
rpmbuild -ba \
  --define '_buildhost inspectah-fixture' \
  --define 'use_source_date_epoch_as_buildtime 1' \
  --define 'clamp_mtime_to_source_date_epoch 1' \
  /root/rpmbuild/SPECS/inspectah-fixture.spec >/tmp/rpmbuild.log 2>&1 \
  || { tail -30 /tmp/rpmbuild.log; exit 1; }
find /root/rpmbuild/RPMS /root/rpmbuild/SRPMS -name '*.rpm' -exec cp {} /fixture/ \;
cd /fixture
for f in *.rpm; do
  printf '%s: ' "$f"
  rpm -qp --qf '%{NAME}|%{EPOCH}|%{VERSION}|%{RELEASE}|%{ARCH}|%{SOURCERPM}\n' "$f"
done
