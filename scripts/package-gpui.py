"""Package prebuilt GPUI desktop binaries using cargo-packager 0.11.8."""

import argparse
import json
import os
import shutil
import subprocess
import sys
import tempfile
import tomllib
from pathlib import Path


ROOT = Path(__file__).resolve().parents[1]
ASSETS = ROOT / "packaging" / "desktop"
PRODUCT = "DeskVNCViewer"
EXECUTABLE = "deskvncviewer"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path, help="Prebuilt GPUI viewer executable")
    parser.add_argument("--dvv", type=Path, required=True, help="Prebuilt dvv executable for the same target")
    parser.add_argument("--target", required=True, help="Rust target for the prebuilt binaries")
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--packager", default="cargo-packager")
    parser.add_argument("--makensis", default="makensis")
    parser.add_argument("--linuxdeploy", default="linuxdeploy")
    args = parser.parse_args()

    formats = {"win32": ["wix"], "linux": ["deb"], "darwin": ["app"]}
    if sys.platform not in formats:
        parser.error(f"Unsupported packaging host {sys.platform}")
    output = args.output.resolve()
    output.mkdir(parents=True, exist_ok=True)
    if any(output.iterdir()):
        parser.error("The package output directory must be empty")

    with (ROOT / "Cargo.toml").open("rb") as file:
        version = tomllib.load(file)["workspace"]["package"]["version"]
    packager = str(Path(args.packager).resolve()) if Path(args.packager).is_file() else args.packager
    extension = ".exe" if sys.platform == "win32" else ""
    with tempfile.TemporaryDirectory(dir=output.parent) as temp:
        stage = Path(temp)
        shutil.copy2(args.binary, stage / (EXECUTABLE + extension))
        shutil.copy2(args.dvv, stage / ("dvv" + extension))
        binaries = [{"path": EXECUTABLE, "main": True}, {"path": "dvv", "main": False}]
        config = {
            "name": EXECUTABLE,
            "productName": PRODUCT,
            "identifier": "com.deskvncviewer.desktop",
            "version": version,
            "publisher": "DeskVNC",
            "description": "VNC, RDP and SSH desktop client",
            "homepage": "https://github.com/iXab3r/DeskVNC",
            "category": "Utility",
            "formats": formats[sys.platform],
            "targetTriple": args.target,
            "outDir": str(output),
            "binariesDir": str(stage),
            "binaries": binaries,
            "icons": [str(ASSETS / file) for file in ("icon.ico", "icon.icns", "icon.png")],
            "deb": {
                "packageName": EXECUTABLE,
                "section": "net",
                "depends": [
                    "libdbus-1-3", "libfontconfig1", "libpipewire-0.3-0", "libvulkan1",
                    "libwayland-client0", "libx11-6", "libxcb1", "libxkbcommon0", "libxkbcommon-x11-0",
                ],
            },
            "macos": {
                "minimumSystemVersion": "12.0",
                "infoPlistPath": str(ASSETS / "Info.plist"),
                "entitlements": str(ASSETS / "entitlements.plist"),
            },
        }
        manifest = stage / "packager.json"
        manifest.write_text(json.dumps(config), encoding="utf-8")
        subprocess.run([packager, "--config", str(manifest)], check=True)
        for package in output.glob(f"{EXECUTABLE}_*"):
            package.rename(package.with_name(PRODUCT + package.name[len(EXECUTABLE):]))

        if sys.platform == "win32":
            binary = stage / f"{EXECUTABLE}.exe"
            setup = output / f"{PRODUCT}_{version}_x64-setup.exe"
            options = [
                "-WX", f"-DVERSION={version}", f"-DVIEWER_EXE={binary}",
                f"-DDVV_EXE={stage / 'dvv.exe'}", f"-DOUTPUT={setup}",
            ]
            subprocess.run([args.makensis, *options, str(ASSETS / "installer.nsi")], check=True)
        elif sys.platform == "linux":
            linuxdeploy = shutil.which(args.linuxdeploy)
            if linuxdeploy is None:
                parser.error("linuxdeploy was not found")
            arch = args.target.split("-", 1)[0].replace("x86_64", "amd64").replace("aarch64", "arm64")
            app_image = output / f"{PRODUCT}_{version}_{arch}.AppImage"
            app_dir = stage / "AppDir"
            deb_data = stage / "deb-data"
            subprocess.run(["dpkg-deb", "--extract", str(next(output.glob("*.deb"))), str(deb_data)], check=True)
            desktop = next(deb_data.glob("usr/share/applications/*.desktop"))
            icon = stage / f"{EXECUTABLE}.png"
            shutil.copy2(ASSETS / "icon.png", icon)
            command = [
                str(Path(linuxdeploy).resolve()), "--appdir", str(app_dir),
                "--desktop-file", str(desktop), "--icon-file", str(icon),
            ]
            for binary in binaries:
                command.extend(("--executable", str(stage / binary["path"])))
            subprocess.run(
                [*command, "--output", "appimage"],
                cwd=stage,
                env={**os.environ, "LDAI_OUTPUT": str(app_image), "APPIMAGE_EXTRACT_AND_RUN": "1"},
                check=True,
            )
        else:
            image = stage / "disk-image"
            image.mkdir()
            subprocess.run(["ditto", str(output / f"{PRODUCT}.app"), str(image / f"{PRODUCT}.app")], check=True)
            (image / "Applications").symlink_to("/Applications")
            architecture = args.target.split("-", 1)[0].replace("aarch64", "arm64")
            subprocess.run(
                ["hdiutil", "create", "-volname", PRODUCT, "-srcfolder", str(image), "-format", "UDZO",
                 str(output / f"{PRODUCT}_{version}_{architecture}.dmg")],
                check=True,
            )


if __name__ == "__main__":
    main()
