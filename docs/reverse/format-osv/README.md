# Ingeniería Inversa — Formato `.osv`

Investigación del contenedor `.osv`, árbol de átomos ISOBMFF/MP4, streams de video/audio y pistas/átomos propietarios de metadatos y telemetría.

## Checklist de inspección inicial (cuando haya una muestra)
1. Inspección con `ffprobe -show_format -show_streams -show_data` y volcado de estructura de cajas MP4 (`moov`, `trak`, `udta`, `meta`, `uuid`, `mdat`).
2. Identificación de cuántas pistas de video existen (dual stream vs stream combinado, proxy LRV).
3. Localización de metadatos de calibración, modelo de cámara, orientación inicial e IMU/gyro.
4. Validación comparativa con al menos 2 muestras distintas (p. ej. distinta resolución/fps o modo de grabación).

## Hallazgos registrados

### [VERIFICADO] Árbol de átomos ISOBMFF inicial de `OSV-001` y `LRF-001`
- **Fuente**: Ejecución de [inspect_osv_atoms.py](../../../research/scripts/inspect_osv_atoms.py) sobre `D:\DCIM\CAM_001\CAM_20260725182409_0033_D.OSV` (`376,616,174` B) y `CAM_20260725182409_0033_D.LRF` (`22,323,950` B).
- **Estructura de nivel superior en `OSV-001`**:
  - `0x0000000000` `ftyp` (28 B): `major=isom`, `minor=512`, `compat=['isom', 'iso2', 'mp41']`
  - `0x000000001c` `free` (8 B), `0x0000000024` `free` (4052 B)
  - `0x0000000ff8` `mdat` (`375,796,246` B)
  - `0x001666420e` `moov` (`124,343` B)
  - `0x00166827c5` **`camd`** (`691,497` B) — caja propietaria de nivel superior al final del archivo (también presente en `LRF-001` en `0x00014a0c75` con `693,881` B).
- **Pistas (`trak`) dentro de `moov` en `OSV-001` (7 pistas)**:
  1. `0x16664282`: `vide` (`VideoHandler`), `hvc1` (HEVC) — `stsz=2532`, `stco=2528` (lente 1).
  2. `0x166658cc`: `vide` (`VideoHandler`), `hvc1` (HEVC) — `stsz=2532`, `stco=2528` (lente 2).
  3. `0x16666f16`: `soun` (`SoundHandler`), `mp4a` (AAC).
  4. `0x1666a08a`: `meta` (`CAM meta`), `djmd` — `stsz=2532`, `stco=2528` (1 muestra por frame de video).
  5. `0x1666b607`: `meta` (`CAM meta`), `djmd` — `stsz=2532`, `stco=2528`.
  6. `0x1666cb84`: `meta` (`CAM dbgi`), `dbgi` — `stsz=2532`, `stco=2528`.
  7. `0x1666e105`: `meta` (`CAM dbgi`), `dbgi` — `stsz=2532`, `stco=2528`.
- **Diferencia observada en `LRF-001`**:
  - Contiene **1 sola pista de video** `avc1` (H.264), `1×mp4a`, **2 pistas `djmd`** (`CAM meta`) y **0 pistas `dbgi`**.
- **Metadatos en `moov/udta` (`0x1666f686`, `78,079` B)**:
  - `\xa9uid`, `dbpm`, `btec` (`beauty_enable=0;...`), `fsid` (`/mnt/media_rw/emulated/DCIM/CAM_001/CAM_20260725182409_0033_D.OSV`).
  - `meta/ilst` (`77,547` B — contenido pendiente de decodificar).
  - `Xtra` (`205` B): contiene `WM/Category` apuntando a **`pb_file:dvtm_oq101.proto`** (correlacionado con `oqb101_proto.dll` en `APP-001`).
- **Pendiente**: inspeccionar `stsd` completo de `hvc1`/`djmd`/`dbgi`, decodificar payloads de `djmd`, `dbgi`, `udta/meta/ilst` y `camd`, y extraer los descriptores protobuf de `oqb101_proto.dll`.

### [VERIFICADO] Schemas Protobuf extraídos y decodificación real de `OSV-001`
- **Fuente**:
  - [extract_proto_descriptors.py](../../../research/scripts/extract_proto_descriptors.py) sobre `oqb101_proto.dll` y `library_proto.dll` (`APP-001`) -> generó `dvtm_oqb101.proto` (96 líneas, `package oqb101`) y `dvtm_library.proto` (1285 líneas).
  - [inspect_osv_payloads.py](../../../research/scripts/inspect_osv_payloads.py) y [decode_osv_proto.py](../../../research/scripts/decode_osv_proto.py) sobre `OSV-001`.
- **Pistas de video y audio (`OSV-001`)**:
  - **Track 1 y Track 2 (`hvc1`)**: `3840x3840` cada una, `timescale=30000`, `stts=[(628, 1001)]` (`29.97` fps, 628 frames, `20.954 s`), `hvcC` **Main 10 (`profile=2`) 10-bit** (`bit_depth=10`, YUV420), `colr=nclx` (`00010001000100` — BT.709).
  - **Track 3 (`mp4a`)**: AAC `48000` Hz, 982 muestras (`1024` ticks/muestra, `20.949 s`).
- **Pistas `djmd` (Tracks 4 y 5) — Protobuf puro `.oqb101.ProductMeta`**:
  - **Track 4 (`CAM meta` #1)**: `Sample 0` (`7,491 B`) incluye `clip_meta` + `stream_meta` (con **`pano_dewarp_params`** completo: 24 perfiles master/slave) + `frame_meta` (con **`IMU_attitude_after_fusion`** de alta frecuencia, `camera_attitude` y `camera_acc`). Muestras siguientes (`~922 B`) llevan `frame_meta`.
  - **Track 5 (`CAM meta` #2)**: `Sample 0` (`309 B`) incluye `clip_meta` + `stream_meta` reducido (`shading_calib_mode_num`) + `frame_meta` de cámara (ISO, exposición, temperatura, `aec_ae`, sin `IMU_attitude_after_fusion`).
- **Pistas `dbgi` (Tracks 6 y 7)**: Protobuf conforme a **`dbginfo_oq101.proto` (`2.0.2`)** con sensor **`OV68A40`** (`~8.9–9.5 KB/frame`).
- **`moov/udta/meta/ilst` (`77,503 B`)**: contiene `©too` (`"Osmo 360"`), `covr` (`36,773 B` JPEG), `snal` (`36,773 B` JPEG) y `tnal` (`3,917 B` JPEG).
- **Caja top-level `camd` (`0x166827c5`, `691,497 B`)**: es un **contenedor MP4 embebido completo** (`ftyp` + `free` + `mdat` `679,974 B` + `moov` `11,479 B` con 2 `trak`s) que almacena copias de los mensajes `dvtm_oq101.proto`.


