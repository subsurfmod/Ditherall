Name:           undithered
Version:        2.1.0
Release:        1%{?dist}
Summary:        Non-destructive dithering, spectral phosphor, video NLE & loop studio
License:        GPL-3.0-or-later
URL:            https://github.com/subsurfmod/Undithered
Source0:        https://github.com/subsurfmod/Undithered/archive/refs/tags/v%{version}.tar.gz

BuildRequires:  cargo
BuildRequires:  rustc
BuildRequires:  gcc
Requires:       love >= 11.4
Recommends:     ffmpeg
Recommends:     vulkan-loader

%global debug_package %{nil}

%description
Undithered Studio combines a parallel Rust dithering, spectral phosphor, and
signal-processing engine (53 dithering/signal algorithms, 64 stackable effects,
53 presets, 15 procedural generators, optical HDR Glare & Bloom v3, multi-track
NLE, vector SVG / Risograph plate / 16-bit PNG / Radiance HDR export, and exact
seamless loop certification) with a LÖVE 11.5 UI.

%prep
%autosetup -n Undithered-%{version}

%build
cd rust-core
cargo build --release --locked

%install
install -Dm755 rust-core/target/release/dither-cli %{buildroot}%{_bindir}/dither-cli
install -Dm755 rust-core/target/release/libdither_core.so %{buildroot}%{_libdir}/undithered/libdither_core.so
install -Dm755 packaging/undithered %{buildroot}%{_bindir}/undithered
install -Dm644 packaging/undithered.desktop %{buildroot}%{_datadir}/applications/undithered.desktop
install -Dm644 love-ui/assets/icon.png %{buildroot}%{_datadir}/icons/hicolor/512x512/apps/undithered.png
mkdir -p %{buildroot}%{_datadir}/undithered/love-ui
cp -a love-ui/. %{buildroot}%{_datadir}/undithered/love-ui/

%files
%license LICENSE
%{_bindir}/undithered
%{_bindir}/dither-cli
%{_libdir}/undithered/libdither_core.so
%{_datadir}/undithered/
%{_datadir}/applications/undithered.desktop
%{_datadir}/icons/hicolor/512x512/apps/undithered.png

%changelog
* Sat Dec 05 2026 Undithered Maintainers <maintainers@undithered.local> - 2.1.0-1
- Major v2.1.0 release: VHS Camcorder Overlay with full CRT & Tape finish (scanlines, 2-pass phosphor bloom, popping lines & flecks, FF/REW twin static bars, V-Sync roll, 4:3/CRT bezel), 6-stage physical VHS Analog Warp + 14 named tape damage presets, smooth C2 Perlin handheld Screen Shake & Skew (zero default skew), bottom transport timecode/frame count + last-frame button + grabbable timeline playhead handle, interactive Brush Masks, GPU 2D FFT, OpenEXR export, Studio Labs, MIDI/OSC/NDI adapters, and offline HTML User Manual (Help -> User Manual / F1)

* Sat Dec 05 2026 Undithered Maintainers <maintainers@undithered.local> - 2.0.0-1
- Major v2.0.0 release: Procedural Graphics & Analog Video Synthesis (31 new effects, 62 total), Mathematical Image & Signal Processing (2D FFT/IFFT, Bit Planes, Wavelets, Morphology/Canny, CLAHE, DCT/DPCM, Math Expression AST), Optical Linear-HDR Glare & Bloom v3 + Modular Raster Weaver (Lissajous, Logic, Spatial Switch, Virtual Rescan, Recursive Silhouettes, Optical Test Card), 53 built-in presets, SVG/Riso/16-bit/HDR export, Loop Seam Certification & Flash Safety QA

* Sat Dec 05 2026 Undithered Maintainers <maintainers@undithered.local> - 1.2.0-1
- Major performance & studio UX release (35x video playback, 14x export, resolution/scaling/cropping lists, editable dither colors, locking, 7 shapes, Group folders, cursors, closable tabs, Video zoom/res, clip colors, preset favorites)

* Fri Dec 04 2026 Undithered Maintainers <maintainers@undithered.local> - 1.1.2-1
- Unpack all built-in presets into real individual editable FX stack stages
- High-resolution 4K/24MP rendering optimizations (LUT linear/sRGB, drag proxy, zero-copy stack)
- Initial native RPM packaging for DNF
