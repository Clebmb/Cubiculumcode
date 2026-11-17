Name:           cubiculumcode-git
Version:        0.4.6.{{{ git_dir_version }}}
Release:        1
Summary:        Lightning-fast and Powerful Code Editor written in Rust
License:        Apache-2.0
URL:            https://github.com/lapce/lapce

VCS:            {{{ git_dir_vcs }}}
Source:        	{{{ git_dir_pack }}}

BuildRequires:  cargo libxkbcommon-x11-devel libxcb-devel vulkan-loader-devel wayland-devel openssl-devel pkgconf libxkbcommon-x11-devel

%description
Cubiculumcode is written in pure Rust, with a UI in Floem (also written in Rust).
It is designed with Rope Science from the Xi-Editor, enabling lightning-fast computation, and leverages wgpu for rendering.

%prep
{{{ git_dir_setup_macro }}}
cargo fetch --locked

%build
cargo build --profile release-lto --package lapce-app --frozen

%install
install -Dm755 target/release-lto/cubiculumcode %{buildroot}%{_bindir}/cubiculumcode
install -Dm644 extra/linux/dev.cubiculumcode.cubiculumcode.desktop %{buildroot}/usr/share/applications/dev.cubiculumcode.cubiculumcode.desktop
install -Dm644 extra/linux/dev.cubiculumcode.cubiculumcode.metainfo.xml %{buildroot}/usr/share/metainfo/dev.cubiculumcode.cubiculumcode.metainfo.xml
install -Dm644 extra/images/logo.png %{buildroot}/usr/share/pixmaps/dev.cubiculumcode.cubiculumcode.png

%files
%license LICENSE*
%doc *.md
%{_bindir}/cubiculumcode
/usr/share/applications/dev.cubiculumcode.cubiculumcode.desktop
/usr/share/metainfo/dev.cubiculumcode.cubiculumcode.metainfo.xml
/usr/share/pixmaps/dev.cubiculumcode.cubiculumcode.png

%changelog
* Mon Jan 01 2024 Jakub Panek
- See full changelog on GitHub
