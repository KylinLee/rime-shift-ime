# Third-party notices

This project builds against and redistributes the following third-party components:

- **librime 1.18.0** — BSD-3-Clause. Source: <https://github.com/rime/librime>. The prebuilt Windows MSVC x64 package is downloaded by `scripts/fetch-deps.ps1`; `rime.dll` is redistributed in `dist/` and by the installer.
- **Rime data** (`rime-prelude`, `rime-luna-pinyin`, `rime-essay`) — LGPL-3.0. Includes `luna_pinyin_simp.schema.yaml` from `rime-luna-pinyin`. See the license files in the upstream repositories:
  - <https://github.com/rime/rime-prelude>
  - <https://github.com/rime/rime-luna-pinyin>
  - <https://github.com/rime/rime-essay>
- **OpenCC data** — Apache-2.0. `dist/rime-data/opencc` is copied from the librime Windows package. Source: <https://github.com/BYVoid/OpenCC>.
- **Microsoft Windows-classic-samples** — MIT. Used only as a TSF implementation reference during M1; not linked into the build. The upstream license is in `third_party/Windows-classic-samples/LICENSE`.
- **windows-rs** — MIT OR Apache-2.0. Source: <https://github.com/microsoft/windows-rs>.

The project itself is MIT-licensed; see `LICENSE`.
