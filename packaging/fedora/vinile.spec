# Vinile for Fedora 43 or later (GTK 4.20 and libadwaita 1.8 are needed): a snapshot of a
# commit on GitHub, with its Rust dependencies vendored, so the build itself is offline. Don't
# call rpmbuild on this file directly: packaging/fedora/build-rpm.sh makes both source tarballs
# from the commit and passes `commit` and `commits`.

%global appid io.github.ahmuro.Vinile
# LTO for the C parts (ring, SQLite, libspa) gives GCC bytecode to Rust's linker, which can't
# read it (on Arch the link fails). The release profile's own LTO still applies.
%global _lto_cflags %{nil}
%{!?commit:%global commit 0000000000000000000000000000000000000000}
%global shortcommit %(c=%{commit}; echo ${c:0:7})
%{!?commits:%global commits 0}
# The tests run by default; `build-rpm.sh --without check` skips them.
%bcond check 1

Name:           vinile
# The same as Cargo.toml's (build-rpm.sh checks). Until a release, packages are snapshots of
# it, numbered by commit, so a newer build is an upgrade.
Version:        0.1.0
Release:        0.%{commits}.git%{shortcommit}%{?dist}
Summary:        Play your music folder, bit-perfect

# Vinile is GPL-3.0-or-later; the rest are the crates built into the program (bliss-audio is
# GPL-3.0-only, so the program as a whole is GPL-3.0). Read from `cargo tree`: when the
# dependencies change, refresh it from what %%cargo_license_summary prints in the build log.
# LICENSE.dependencies holds the full breakdown, crate by crate.
License:        %{shrink:
    GPL-3.0-or-later AND
    GPL-3.0-only AND
    MPL-2.0 AND
    Apache-2.0 AND
    (Apache-2.0 AND ISC) AND
    (Apache-2.0 OR ISC OR MIT) AND
    (Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT) AND
    (BlueOak-1.0.0 OR MIT OR Apache-2.0) AND
    (BSD-2-Clause OR Apache-2.0 OR MIT) AND
    BSD-3-Clause AND
    (BSD-3-Clause OR Apache-2.0) AND
    BSL-1.0 AND
    CC0-1.0 AND
    CDLA-Permissive-2.0 AND
    ISC AND
    MIT AND
    (MIT OR Apache-2.0) AND
    ((MIT OR Apache-2.0) AND Unicode-3.0) AND
    (MIT OR Apache-2.0 OR Zlib) AND
    Unlicense AND
    (Unlicense OR MIT) AND
    Zlib AND
    (0BSD OR MIT OR Apache-2.0)
}
URL:            https://github.com/ahmuro/vinile
Source0:        %{url}/archive/%{commit}/vinile-%{shortcommit}.tar.gz
# The crates from Cargo.lock (`cargo vendor`), made by build-rpm.sh.
Source1:        vinile-%{shortcommit}-vendor.tar.xz

ExclusiveArch:  %{rust_arches}

# 25 added building with vendored crates (%%cargo_prep -v).
BuildRequires:  cargo-rpm-macros >= 25
BuildRequires:  clang-devel
BuildRequires:  glib2-devel
BuildRequires:  pkgconfig(gtk4) >= 4.20
BuildRequires:  pkgconfig(libadwaita-1) >= 1.8
BuildRequires:  pkgconfig(libpipewire-0.3)
BuildRequires:  desktop-file-utils
BuildRequires:  appstream

Requires:       hicolor-icon-theme
Suggests:       %{name}-gpu

%description
Vinile is a local music player for GNOME and KDE. It plays your music folder
bit-perfectly through PipeWire, follows changes to it live, keeps .m3u8
playlists as the source of truth, and learns how your music sounds (optional
audio analysis) to make radios and mixes. It never changes your music files.

%package        gpu
Summary:        Runs Vinile's audio analysis on the graphics card
License:        %{shrink:
    GPL-3.0-or-later AND
    MPL-2.0 AND
    Apache-2.0 AND
    (Apache-2.0 OR BSL-1.0) AND
    (Apache-2.0 WITH LLVM-exception) AND
    (Apache-2.0 WITH LLVM-exception OR Apache-2.0 OR MIT) AND
    (BlueOak-1.0.0 OR MIT OR Apache-2.0) AND
    (BSD-2-Clause OR Apache-2.0 OR MIT) AND
    BSD-3-Clause AND
    BSL-1.0 AND
    ISC AND
    MIT AND
    (MIT OR Apache-2.0) AND
    ((MIT OR Apache-2.0) AND Unicode-3.0) AND
    (MIT OR Apache-2.0 OR Zlib) AND
    Unicode-3.0 AND
    (Unlicense OR MIT) AND
    Zlib AND
    (0BSD OR MIT OR Apache-2.0)
}
Requires:       %{name}%{?_isa} = %{version}-%{release}
Requires:       vulkan-loader

%description    gpu
A helper program that runs Vinile's audio analysis network on the graphics card
through Vulkan, much faster than on the processor. Vinile uses it when it is
installed and a Vulkan driver works; otherwise analysis runs on the processor.

%prep
%autosetup -n vinile-%{commit} -a1
%cargo_prep -v vendor

%build
# The programs' last compile steps take 9 GB or more each (one codegen unit, full debug info):
# one job per 4 GB of memory, so a 32 GB machine doesn't run out (16 jobs did).
%constrain_build -m 4096
%cargo_build
%{cargo_license_summary}
%{cargo_license} > LICENSE.dependencies
%{cargo_vendor_manifest}

%install
# A workspace, not a crate: the programs are copied from target/rpm (not %%cargo_install).
install -Dpm0755 target/rpm/vinile %{buildroot}%{_bindir}/vinile
# Fedora's place for a program's helpers; Vinile looks there.
install -Dpm0755 target/rpm/vinile-gpu %{buildroot}%{_libexecdir}/vinile/vinile-gpu
install -Dpm0644 crates/app/data/%{appid}.desktop -t %{buildroot}%{_datadir}/applications
install -Dpm0644 crates/app/data/%{appid}.metainfo.xml -t %{buildroot}%{_metainfodir}
install -Dpm0644 crates/app/data/icons/hicolor/scalable/apps/%{appid}.svg \
    -t %{buildroot}%{_datadir}/icons/hicolor/scalable/apps
install -Dpm0644 crates/app/data/icons/hicolor/symbolic/apps/%{appid}-symbolic.svg \
    -t %{buildroot}%{_datadir}/icons/hicolor/symbolic/apps

%check
desktop-file-validate %{buildroot}%{_datadir}/applications/%{appid}.desktop
appstreamcli validate --no-net %{buildroot}%{_metainfodir}/%{appid}.metainfo.xml
%if %{with check}
# The tests over sample files skip themselves: the files aren't in the sources. `--tests`:
# the unit and integration tests, without building the 18 example programs too (developer
# tools, not packaged), which with the rpm profile's settings ran a 32 GB machine out of
# memory. There are no doc tests. (%%constrain_build above applies here too.)
%cargo_test -- --tests
%endif

# Each package with Rust code lists the vendored crates: cargo-vendor.txt gives it the
# bundled(crate(…)) Provides Fedora requires.
%files
%license LICENSE LICENSE.dependencies cargo-vendor.txt
%doc README.md docs/user-guide.md
%{_bindir}/vinile
%{_datadir}/applications/%{appid}.desktop
%{_metainfodir}/%{appid}.metainfo.xml
%{_datadir}/icons/hicolor/scalable/apps/%{appid}.svg
%{_datadir}/icons/hicolor/symbolic/apps/%{appid}-symbolic.svg

%files gpu
%license LICENSE LICENSE.dependencies cargo-vendor.txt
%dir %{_libexecdir}/vinile
%{_libexecdir}/vinile/vinile-gpu

%changelog
* Sun Dec 13 2026 ahmuro - 0.1.0-0.1
- First package
