#!/bin/sh
# Packs target/release/Slintfin into target/Slintfin-x86_64.AppImage. Needs a
# Linux with libmpv; the result only runs on systems that are at least as new.
set -eu
cd "$(dirname "$0")/.."

build=target/appimage
tool=$build/linuxdeploy
mkdir -p "$build"
if [ ! -e "$tool" ]; then
    curl -fL --retry 3 -o "$tool.part" \
        https://github.com/linuxdeploy/linuxdeploy/releases/download/1-alpha-20251107-1/linuxdeploy-x86_64.AppImage
    echo "c20cd71e3a4e3b80c3483cef793cda3f4e990aca14014d23c544ca3ce1270b4d  $tool.part" | sha256sum -c
    chmod +x "$tool.part"
    mv "$tool.part" "$tool"
fi

app=$build/AppDir
rm -rf "$app"
mkdir -p "$app/apprun-hooks" "$app/usr/share/doc/slintfin"
cp LICENSE "$app/usr/share/doc/slintfin/LICENSE.txt"
cp packaging/licenses/*.txt "$app/usr/share/doc/slintfin/"

# libva is included, but the video drivers it loads are not. It only looks for
# those where Ubuntu has them.
cat > "$app/apprun-hooks/libva.sh" <<'HOOK'
export LIBVA_DRIVERS_PATH="${LIBVA_DRIVERS_PATH:-/usr/lib/x86_64-linux-gnu/dri:/usr/lib64/dri:/usr/lib/dri}"
HOOK

# AppImages usually need FUSE, which containers and CI don't have.
export APPIMAGE_EXTRACT_AND_RUN=1
# The strip that comes with linuxdeploy breaks on newer libraries.
export NO_STRIP=1
export LDAI_OUTPUT=Slintfin-x86_64.AppImage
# Where apps like Gear Lever and AppImageUpdate find new versions: this file of the
# latest release on GitHub. It is made along with the AppImage, by zsyncmake.
export LDAI_UPDATE_INFORMATION="gh-releases-zsync|realSZ27|slintfin|latest|$LDAI_OUTPUT.zsync"
cp target/release/Slintfin "$build/slintfin"
"$tool" --appdir "$app" \
    --executable "$build/slintfin" \
    --desktop-file packaging/slintfin.desktop \
    --icon-file packaging/slintfin.svg \
    --output appimage
mv "$LDAI_OUTPUT" "$LDAI_OUTPUT.zsync" target/
