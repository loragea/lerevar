## RPM package for the headless Lerevar host daemon and the command-line
## client — the same contents packaging/build-host-deb.sh puts in the .deb:
## /usr/bin/lerevar-host, /usr/bin/lerevar-cli, a systemd unit that ships
## disabled, /etc/lerevar/ for the config, and the operator guide.
##
## Build from a release tarball of a tag:
##   spectool -g -R packaging/rpm/lerevar-host.spec
##   rpmbuild -ba packaging/rpm/lerevar-host.spec
##
## Needs the Rust toolchain and network access for `cargo build` (crates.io);
## for a fully offline build, vendor the crates first and drop a
## .cargo/config.toml pointing at the vendor directory into %{_builddir}.

Name:           lerevar-host
Version:        0.2.0
Release:        1%{?dist}
Summary:        Headless TES3MP host daemon and command-line Lerevar client

License:        GPL-3.0-only
URL:            https://github.com/loragea/lerevar
Source0:        %{url}/archive/v%{version}/lerevar-%{version}.tar.gz

BuildRequires:  cargo
BuildRequires:  rust
BuildRequires:  gcc
BuildRequires:  systemd-rpm-macros

Requires(pre):  shadow-utils
# Keeps server scripts away from the rest of the host.
Recommends:     bubblewrap
# Official TES3MP servers need it and do not bring it along.
Recommends:     luajit
# Fetches the server scripts that co-admins choose.
Recommends:     git
%{?systemd_requires}

%description
lerevar-host hosts one owned Lerevar instance on a machine with no desktop: it
rebuilds the instance's mod manifest, serves it and the mod files to Lerevar
clients over HTTP (or HTTPS), and runs the instance's TES3MP dedicated server.
It logs to stderr, exits on SIGTERM, and expects a service manager to own it;
the systemd unit in this package ships disabled.

lerevar-cli is the matching command-line client: "lerevar-cli sync" is headless
player-side sync for a Linux box with no desktop, and "lerevar-cli admin"
drives a headless host's /admin routes as a co-admin over a bearer token.

This package contains no Morrowind or TES3MP game data.

%prep
%autosetup -n lerevar-%{version}

%build
cd src-tauri
cargo build --release -p lerevar-host -p lerevar-cli

%install
install -D -m 0755 src-tauri/target/release/lerevar-host %{buildroot}%{_bindir}/lerevar-host
install -D -m 0755 src-tauri/target/release/lerevar-cli  %{buildroot}%{_bindir}/lerevar-cli

# Same rewrite the .deb build does: the checked-in unit is the from-source
# example and points at /usr/local/bin, while the package owns %{_bindir}.
sed 's,/usr/local/bin/lerevar-host,%{_bindir}/lerevar-host,g' \
    packaging/systemd/lerevar-host.service \
    > %{buildroot}/lerevar-host.service.tmp
install -D -m 0644 %{buildroot}/lerevar-host.service.tmp \
    %{buildroot}%{_unitdir}/lerevar-host.service
rm -f %{buildroot}/lerevar-host.service.tmp

install -d -m 0750 %{buildroot}%{_sysconfdir}/lerevar
install -D -m 0644 docs/headless-hosting.md \
    %{buildroot}%{_docdir}/%{name}/headless-hosting.md

%pre
# The service account the unit runs as; its home is where
# docs/headless-hosting.md puts the instance trees.
getent group lerevar >/dev/null || groupadd -r lerevar
getent passwd lerevar >/dev/null || \
    useradd -r -g lerevar -d /srv/lerevar -s /sbin/nologin \
            -c "Lerevar headless TES3MP host" lerevar
exit 0

%post
# Registers the unit with systemd without enabling it: an operator has to write
# /etc/lerevar/config.json and set an instance up before starting anything.
%systemd_post lerevar-host.service
if [ ! -d /srv/lerevar ]; then
    mkdir -p /srv/lerevar
fi
chown lerevar:lerevar /srv/lerevar
chmod 0755 /srv/lerevar

%preun
%systemd_preun lerevar-host.service

%postun
%systemd_postun_with_restart lerevar-host.service

%files
%license LICENSE
%{_bindir}/lerevar-host
%{_bindir}/lerevar-cli
%{_unitdir}/lerevar-host.service
%dir %attr(0750, root, lerevar) %{_sysconfdir}/lerevar
%dir %{_docdir}/%{name}
%{_docdir}/%{name}/headless-hosting.md
