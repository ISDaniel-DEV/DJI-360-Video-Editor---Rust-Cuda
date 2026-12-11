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

