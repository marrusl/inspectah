# Real-host fixture for the carried-file ownership checks (spec R2, R12,
# T17). It ships a sysusers.d file that declares appsvc with no fixed id
# and no g line, so the scan records appsvc and its implied group as
# declared without a pin, and the export writes an override at
# /etc/sysusers.d/inspectah-test-appsvc.conf that pins both.
#
# Build inside a UBI container of the target release:
#   rpmbuild -bb --define "_topdir $PWD/rpmbuild" inspectah-test-appsvc.spec

Name:           inspectah-test-appsvc
Version:        1.0
Release:        1
Summary:        Test package that declares appsvc in sysusers.d
License:        Apache-2.0
BuildArch:      noarch

%description
Ships /usr/lib/sysusers.d/inspectah-test-appsvc.conf declaring the user
appsvc with no fixed id. For inspectah's real-host ownership checks only.

%prep

%build

%install
mkdir -p %{buildroot}%{_prefix}/lib/sysusers.d
echo "u appsvc - \"inspectah test service\" /var/lib/app /sbin/nologin" \
    > %{buildroot}%{_prefix}/lib/sysusers.d/%{name}.conf

%files
%{_prefix}/lib/sysusers.d/%{name}.conf
