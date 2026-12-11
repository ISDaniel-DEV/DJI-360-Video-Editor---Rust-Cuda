# Estado del Proyecto (`PROJECT_STATE`)

> **Última actualización**: 2026-12-11
> **Fase actual**: `Fase 0 — Inicialización y preparación del entorno de investigación`

## Objetivo general
Realizar ingeniería inversa del formato de video 360° **`.osv`** de DJI y de las capacidades de edición de su aplicación original, para **reconstruir una app propia de edición de archivos `.osv` 360°**.

## Qué tenemos ahora mismo
- [x] Estructura lógica de carpetas creada (`docs/`, `samples/`, `external/`, `research/`, `tools/`, `app/`).
- [x] Sistema de contexto automático entre chats configurado (`AGENTS.md`, `docs/context/`, `.agents/skills/`).
- [x] Repositorio Git y `.gitignore` configurados para proteger contra binarios pesados.
- [x] Toolkit de ingeniería inversa `morluto/rea` clonado en `external/rea/`.
- [ ] Configurar/vincular `rea` si se va a usar con Ghidra/IDA/Frida sobre la app original.
- [ ] Muestras `.osv` reales añadidas a `samples/osv/` y catalogadas en `samples/README.md`.
- [ ] Binario/paquete de la app original analizado (si se usa como referencia).
- [ ] Especificación inicial del contenedor `.osv`, tracks y metadata IMU/calibración.
- [ ] Definición del stack y arquitectura de la nueva app editora en `docs/architecture/README.md`.

## Progreso reciente
- **2026-12-11**:
  - Se diseñó e inicializó la arquitectura completa del repositorio orientada a ingeniería inversa de `.osv` 360° y reconstrucción de la aplicación editora.
  - Se clonó `https://github.com/morluto/rea.git` en `external/rea/` y se documentó en [external/README.md](../../external/README.md).

## Próximos pasos inmediatos
1. **Aportar muestras de trabajo**: colocar al menos 1–2 archivos `.osv` de ejemplo en `samples/osv/` (y opcionalmente un export de referencia de la app oficial en `samples/exports/` o el paquete de la app en `samples/app-binaries/`) y catalogarlos en `samples/README.md`.
2. **Inspección inicial del contenedor `.osv`**: analizar estructura de átomos/cajas (ISOBMFF/MP4), streams de video/audio/datos y metadatos con scripts en `research/scripts/`, documentando en `docs/reverse/format-osv/README.md`.
3. **Definir requisitos del editor MVP**: concretar en `docs/spec/app-requirements.md` qué plataforma (Windows/macOS/Linux/Web/Mobile) y funciones prioritarias tendrá la nueva app (reproducción 360, stitching, estabilización, reframe/keyframes, exportación).

## Bloqueos / Dependencias actuales
- Se necesitan archivos `.osv` de muestra (y opcionalmente referencia de la app original) para comenzar la verificación técnica real.
