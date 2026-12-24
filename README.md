# Building

## Windows 
1. Download the [mpv-dev-x86_64 package](https://sourceforge.net/projects/mpv-player-windows/files/libmpv/) 
2. Copy libmpv-2.dll into libs\
3. In an x64 Native Tools prompt run:
  ```bat
  cd libs
  lib /def:mpv.def /name:libmpv-2.dll /out:mpv.lib /MACHINE:X64
  ```