# Packages and CI

Two workflows:

- **CI** (`.github/workflows/ci.yml`) runs on every push and pull request: the test suite on
  Linux x86_64 (tests that need the GVWin CDs, a germ or a disk skip themselves), and a build
  of the bare-metal UEFI program with nightly Rust.
- **Release** (`.github/workflows/release.yml`) builds ready-to-run GlobalView packages for
  Linux, macOS and Windows and the bare-metal UEFI zip, and publishes them:
  - after every push to main whose CI passes, as the `nightly` pre-release, which it replaces
    together with its tag. The files are named `gvwin-nightly-COMMIT-...`, and Help > About and
    the bare-metal start-up log show `nightly.COMMIT`;
  - on tags `vX.Y.Z`, as the tag's GitHub release.

  Started by hand on a branch it builds the packages as workflow artifacts, named like a
  nightly's, and publishes nothing.

To release, set `version` in Cargo.toml, commit, then tag and push: `git tag v0.2.0 && git
push origin v0.2.0`. The release workflow's jobs:

0. **Version** (`scripts/release-version.sh`) names the release. A tag must be `v` followed by
   Cargo.toml's version, otherwise the release fails before anything is built.
1. **GVWin installation archive** (Ubuntu):
   - `scripts/fetch-cds.sh` downloads the GVWin 2.1 and 2.2 CD images. It tries bitsavers.org,
     then its mirrors (trailing-edge.com, mirrorservice.org, uni-stuttgart.de,
     computerhistory.org) and checks each image against its SHA-256. The images are cached
     between runs.
   - `scripts/build-disk.sh` builds the disk at the largest size GVWMAIN can address, with every
     package and module installed and the 2.2 upgrade applied. The printer fonts are left out.
   - `scripts/make-payload.sh` packs the installation directory into `gvwin-data.tar.xz`. This is
     a tar archive of the disk, config.toml, the germ, KEYBD.DAT, the help files, the Xerox
     TrueType fonts and GV Admin's files. It is compressed with xz at its strongest settings:
     LZMA2 preset 9e, a 128 MiB dictionary, and pb=1 lp=1 for the disk's 16-bit words. A
     freshly built installation of about 60 MB comes to about 16 MB; the AppImage is about 18 MB.
     It runs with GNU tar (`gtar` or a GNU `tar`) or with bsdtar, macOS's tar, which has no
     `--mode` and is given an mtree manifest with the same fixed owner and mode instead. It
     fails, leaving no archive, if tar fails or the archive does not hold every file.
2. **Package**, one job per platform, puts the archive into the program:
   - **Linux:** `scripts/package-linux.sh` builds an x86_64 AppImage with linuxdeploy. The
     archive is `usr/share/gvwin-port/gvwin-data.tar.xz`. Make the AppImage executable and run
     it. On hosts without FUSE, set `APPIMAGE_EXTRACT_AND_RUN=1`.
   - **macOS:** `scripts/package-macos.sh` builds `GlobalView.app` as a universal binary (Apple
     Silicon and Intel, macOS 11 or later), ad-hoc signed, inside a `.tar.gz`. The archive is
     `Contents/Resources/gvwin-data.tar.xz`. The app is not notarized, so the first start needs
     right-click > Open.
   - **Windows:** `scripts/package-windows.ps1` builds one standalone x86_64 `.exe` with an
     icon, version information and a statically linked MSVC runtime. The archive is appended to
     the program, followed by its length (u64 little-endian) and `GVWPAYL1`.
   Each job also builds `gvesp` (the ESP image builder) for its platform, as a universal
   binary on macOS.
3. **Package (bm-x86_64-uefi)** (Ubuntu, nightly Rust with `rust-src`):
   `scripts/package-uefi.sh` builds the UEFI program and makes
   `gvwin-VERSION-bm-x86_64-uefi.zip` with `EFI/BOOT/BOOTX64.EFI`, the installation archive
   (unpacked into `\GVWIN` on the first boot), `README.txt`, `make-esp.sh` / `make-esp.ps1`
   and the three `gvesp` binaries. The job checks the zip and makes an image from it with
   `make-esp.sh` (docs/baremetal.md).
4. **Publish** (`scripts/release-publish.sh`) creates the GitHub release with the four packages.
   The notes list the commits since the previous nightly, or since the previous `vX.Y.Z` tag;
   re-running it for a tag replaces the files.

The packages contain Xerox's software, which CI downloads from bitsavers. None of it is in this
repository.

## First run and the user data directory

When a packaged gvwin is started without `--dir`, its GVWin directory is the per-user data
directory:

| Host    | Directory                                                     |
|---------|---------------------------------------------------------------|
| Windows | `%APPDATA%\gvwin-port`                                        |
| macOS   | `~/Library/Application Support/gvwin-port`                    |
| Linux   | `$XDG_DATA_HOME/gvwin-port` (by default `~/.local/share/gvwin-port`) |

`GVWIN_DATA_DIR` names another directory.

gvwin unpacks the archive into that directory, which takes about a second, in two cases:

- on the first run;
- whenever its settings (config.toml, or an older GVWIN.INI) or the disk they name
  (`machine.disk`) is missing.

After unpacking, gvwin writes the host's time zone into the disk, as GVWin Setup did with the
zone chosen during installation (`gvdisk timezone DISK host|TZ` shows or changes it later).

Unpacking never replaces files that are already there. A config.toml you have edited stays as
it is; delete the disk to get a fresh one.

Everything GlobalView writes goes to this directory:

- the disk (`GVWIN001.DSK`);
- `config.toml`, when it is created (gvwin does not change it afterwards);
- `OUTLOAD` (Exit with Quick Restart);
- `SPOOL` (print jobs);
- `gvwin.log`, which holds the reason when a packaged gvwin cannot start. On Windows the reason
  is also shown in a message box.

## Other ways to find the archive

Besides the locations above, gvwin also looks for the archive in these places:

- the file named by `GVWIN_PAYLOAD`;
- `gvwin-data.tar.xz` in the program's own directory.

You can therefore package a gvwin built from source by placing the archive beside it.

## Icons

Run `python3 scripts/make-icons.py` with Pillow installed to regenerate the application
icons from `packaging/icon-source.png`, the original 32×32 bitmap. Larger icons use
integer nearest-neighbor scaling, except the 48×48 Windows icon, which uses Lanczos
scaling to fill the frame. The script writes
`packaging/icon.png` (1024 px), `packaging/icon-512.png` (Linux), `packaging/icon.ico` (Windows)
and `packaging/icon.icns` (macOS).
