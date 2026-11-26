# Real-host fixture for the carried-file ownership checks (spec R10, T33).
# Its %pre creates appuser at uid 1500 when no appuser exists. On the
# test host appuser already exists as a local user at uid 1001, so the
# install there changes nothing; in the image the package creates
# appuser at 1500, and the export's guard must stop the build.
#
# Build inside a UBI container of the target release:
#   rpmbuild -bb --define "_topdir $PWD/rpmbuild" inspectah-test-appuser.spec

Name:           inspectah-test-appuser
Version:        1.0
Release:        1
Summary:        Test package that creates appuser at uid 1500
License:        Apache-2.0
BuildArch:      noarch
Requires(pre):  shadow-utils

%description
Creates the account appuser at uid and gid 1500 when it does not exist.
For inspectah's real-host ownership checks only.

%prep

%build

%install
mkdir -p %{buildroot}%{_datadir}/%{name}
echo "inspectah real-host fixture" > %{buildroot}%{_datadir}/%{name}/README

%pre
getent group appuser >/dev/null || groupadd -r -g 1500 appuser
getent passwd appuser >/dev/null || \
    useradd -r -u 1500 -g appuser -M -d / -s /sbin/nologin appuser
exit 0

%files
%{_datadir}/%{name}/README
