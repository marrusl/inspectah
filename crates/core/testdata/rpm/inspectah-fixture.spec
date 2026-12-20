# A made-up package for inspectah's RPM header reader tests: one small
# text file and nothing else. See README for how to rebuild it.

%global debug_package %{nil}

Name:           inspectah-fixture
Epoch:          7
Version:        1.2.3
Release:        4
Summary:        Test fixture for the inspectah RPM header reader
License:        MIT
Packager:       inspectah test fixture
Source0:        inspectah-fixture.txt

%description
A made-up arch-specific package with a nonzero epoch. It installs one text
file, so that tests can read a header rpmbuild wrote.

%package        noarch
Epoch:          0
Summary:        Noarch test fixture for the inspectah RPM header reader
BuildArch:      noarch

%description    noarch
The noarch half of the made-up fixture package.

%prep

%build

%install
install -D -m 0644 %{SOURCE0} %{buildroot}%{_datadir}/%{name}/arch.txt
install -D -m 0644 %{SOURCE0} %{buildroot}%{_datadir}/%{name}-noarch/noarch.txt

%files
%{_datadir}/%{name}/

%files noarch
%{_datadir}/%{name}-noarch/

%changelog
* Sun Dec 20 2026 inspectah test fixture - 7:1.2.3-4
- A made-up fixture package.
