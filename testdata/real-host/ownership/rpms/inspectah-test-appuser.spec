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
# Create appuser at 1500 only when it is absent, and fail the install
# if creation fails or leaves the account at another id: R10 needs the
# image's appuser at exactly 1500. An appuser that already exists (the
# test host's local user) is left as it is.
if ! getent group appuser >/dev/null; then
    groupadd -r -g 1500 appuser || exit 1
    [ "$(getent group appuser | cut -d: -f3)" = 1500 ] || exit 1
fi
if ! getent passwd appuser >/dev/null; then
    useradd -r -u 1500 -g appuser -M -d / -s /sbin/nologin appuser || exit 1
    [ "$(getent passwd appuser | cut -d: -f3)" = 1500 ] || exit 1
fi

%files
%{_datadir}/%{name}/README
