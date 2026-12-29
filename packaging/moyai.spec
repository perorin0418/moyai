%global debug_package %{nil}

Name:           moyai
# リリースの手順は --define "moyai_version X.Y.Z" で Cargo.toml と同じ版を渡す
Version:        %{?moyai_version}%{!?moyai_version:0.1.0}
Release:        1%{?dist}
Summary:        Share the disks of Fedora PCs as one storage with mergerfs and NFSv4
License:        LicenseRef-Unspecified
URL:            https://github.com/perorin0418/moyai
Source0:        %{name}-%{version}.tar.gz

BuildRequires:  cargo
BuildRequires:  rust
BuildRequires:  gcc
BuildRequires:  systemd-rpm-macros

# mergerfs は Fedora の公式リポジトリに無いので、moyai install が用意する
Requires:       nfs-utils
Requires:       fuse3
Requires:       firewalld
Requires:       systemd
Requires:       util-linux
Requires:       policycoreutils
Requires:       libselinux-utils

%description
moyai bundles the disks of several Fedora PCs into one shared storage (/mnt/pool)
using mergerfs and NFSv4, and keeps the configuration of all PCs in sync.

%prep
%setup -q

%build
cargo build --release --locked

%install
install -Dm0755 target/release/moyai %{buildroot}%{_bindir}/moyai
install -Dm0644 packaging/moyai.service %{buildroot}%{_unitdir}/moyai.service

%post
%systemd_post moyai.service

%preun
%systemd_preun moyai.service

%postun
%systemd_postun_with_restart moyai.service

%files
%doc README.md
%{_bindir}/moyai
%{_unitdir}/moyai.service
