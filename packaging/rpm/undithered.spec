Name:           undithered
Version:        3.2.1
Release:        1%{?dist}
Summary:        Ditherall — Non-destructive dithering, Modulation Studio, 33 Color Systems & video NLE
License:        GPL-3.0-or-later
URL:            https://github.com/subsurfmod/Undithered
Source0:        https://github.com/subsurfmod/Undithered/archive/refs/tags/v%{version}.tar.gz

BuildRequires:  cargo
BuildRequires:  rustc
BuildRequires:  gcc
Requires:       love >= 11.4
Requires:       vulkan-loader
Recommends:     ffmpeg
Recommends:     mesa-vulkan-drivers

%global debug_package %{nil}

%description
Ditherall combines a parallel Rust dithering, programmable Modulation Studio,
33 Color Systems, procedural electronic material, and signal-processing engine
(53 dithering/signal algorithms, 68 stackable effects, 120 built-in presets,
15 procedural generators, transparent checkerboard stage & true-alpha export,
Advanced Glitch & Signal Corruption, optical HDR Glare & Bloom v3, multi-track
NLE with active RAM preview caching, vector SVG / Risograph plate / 16-bit PNG /
Radiance HDR export, exact seamless loop certification, and automatic compiled-
release updates) with a LÖVE 11.5 UI.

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
* Wed Dec 09 2026 Ditherall Maintainers <maintainers@ditherall.local> - 3.2.1-1
- Patch release: harden image import memory use, require updater checksums, improve source launcher rebuild detection, and optimize material/modulation/video rendering paths

* Tue Dec 08 2026 Ditherall Maintainers <maintainers@ditherall.local> - 3.2.0-1
- Rebranded to Ditherall v3.2.0: Creative Control & Programmable Effects (Modulation Studio with flagship Emissive Lattice — Spectral Silhouette + 8 companion presets, 3-depth inspector, multi-route modulation popover & interactive Response Curve editor), 33 Color Systems engine, Transparent Checkerboard Stage & True Alpha Exporting, 68 composable FX layers, 120 built-in presets, and Automatic Compiled-Release Updater

* Tue Dec 08 2026 Undithered Maintainers <maintainers@undithered.local> - 3.1.0-1
- Minor v3.1.0 release: Live real-time SDL2 audio playback with hot-swappable PipeWire/PulseAudio/ALSA/JACK output devices & test chime, automatic linked audio track creation on import/add, full 15-category Application Preferences suite with interactive key rebinding & cache controls, full isolated Pre-Comp sub-timeline editing + single/batch Pre-Comp rendering with full export controls, After Effects everyday NLE editing parity (Null Objects, Parenting, Motion Blur, Track Mattes, Clip Masks, On-Canvas Transform Gizmo, Marquee Multi-Select, Markers, Copy/Paste FX, Easy Ease), CRT TV Turn-Off effect, continuous default glitch timing, and selected-track targeting fixes

* Sat Dec 05 2026 Undithered Maintainers <maintainers@undithered.local> - 3.0.0-1
- Major v3.0.0 release: Complete Advanced Glitch & Signal Corruption engine (26+1 modular effects, scene-linear HDR emission pipeline, native wgpu/Vulkan compute shaders, 11 two-source glitch transitions, Timeline Events lane, 28 glitch presets + Blackwall Breach + 19 Glitch/Dither/FX hybrids = 101 built-in presets), active bounded RAM Preview Frame Caching in Video Editor for locked-FPS high-resolution playback, 11x speedup on 5K Advanced Glitch + Rayon/LUT optimizations across top effects, and linked-artwork drag slider stability fix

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
