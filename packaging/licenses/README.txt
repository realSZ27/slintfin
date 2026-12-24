Slintfin itself is under the MIT license, see LICENSE.txt. It is made with and
distributed together with other software:

mpv (libmpv) - https://mpv.io
FFmpeg       - https://ffmpeg.org
    On Windows, both are inside of libmpv-2.dll, in a build without the parts
    that are only under the GPL: https://github.com/zhongfly/mpv-winbuild
    That build is under the LGPL, version 3 or later (parts of it also under
    version 2.1 or later). You can replace the file with your own build of
    libmpv. mpv-version.txt says which one it is. The source code is at
    https://github.com/mpv-player/mpv and https://git.ffmpeg.org/ffmpeg.git

    The AppImage contains libmpv, FFmpeg and other libraries from Ubuntu 24.04
    instead, some of them under the GPL. That makes the AppImage as a whole
    available under the GPL, version 3. The license of each library is in
    usr/share/doc inside of it, and the source code is at
    https://packages.ubuntu.com/source/noble/

Slint - https://slint.dev
    Used under the Slint Royalty-free License 2.0 on Windows, and under the GPL,
    version 3, in the AppImage.

The code that connects mpv to Slint is based on work by maurges:

    Copyright (c) 2024 maurges <contact@morj.men>

    under the same MIT license as Slintfin.
