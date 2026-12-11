# Laboratorio de Investigación (`research/`)

Espacio para experimentos rápidos, pruebas de concepto (PoC) y volcados temporales.

- `scripts/` — Scripts exploratorios (Python, PowerShell, FFmpeg, etc.) para inspeccionar cajas MP4/ISOBMFF, extraer flujos IMU, probar proyecciones fisheye -> equirectangular o comparar frames.
- `dumps/` — Salidas crudas (`ffprobe`, dumps hexadecimales, árboles de átomos). **Ignorado en `.gitignore`** para no ensuciar el repositorio.

Cuando un script de `research/scripts/` pase a ser una herramienta estable de uso diario, muévelo y documéntalo en `tools/`.
