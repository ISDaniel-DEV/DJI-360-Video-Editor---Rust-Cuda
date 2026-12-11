# AGENTS.md — Contexto Persistente de ReverseDJI

Este archivo se carga automáticamente al abrir cualquier conversación en este workspace. Su función es garantizar continuidad total entre chats.

## 1. Propósito del proyecto
**ReverseDJI** tiene como objetivo hacer ingeniería inversa del formato de video 360° **`.osv`** de DJI (y de los flujos/librerías de su aplicación original) para **reconstruir una aplicación propia de edición de video 360° `.osv`** (visualización, stitching/proyección, estabilización, reencuadre/keyframes y exportación).

## 2. Protocolo obligatorio al iniciar un chat
Antes de proponer cambios o investigar desde cero:
1. Lee [docs/context/PROJECT_STATE.md](docs/context/PROJECT_STATE.md) para conocer la fase actual, lo último completado y los siguientes pasos.
2. Si la tarea toca decisiones previas o incógnitas, consulta [docs/context/DECISIONS.md](docs/context/DECISIONS.md) y [docs/context/OPEN_QUESTIONS.md](docs/context/OPEN_QUESTIONS.md).
3. Si existe documentación en `docs/spec/` o `docs/reverse/` relevante para el área de trabajo, léela antes de asumir detalles del formato o de la app.

## 3. Mapa lógico de carpetas (dónde va cada cosa)
- `docs/context/` — Memoria viva entre sesiones (`PROJECT_STATE.md`, `DECISIONS.md`, `OPEN_QUESTIONS.md`, `GLOSSARY.md`).
- `docs/reverse/` — Investigación en curso, hallazgos brutos, hipótesis y análisis por subsistema:
  - `app/` — Ingeniería inversa de la app original (UI, flujos, binarios nativos, shaders, SDK).
  - `format-osv/` — Estructura del contenedor `.osv` (cajas/átomos MP4/ISOBMFF, streams, audio, IMU, thumbnails).
  - `stitching-projection/` — Geometría dual-fisheye, calibración de lentes, equirectangular, estabilización y horizonte.
  - `export-pipeline/` — Códecs, contenedores de salida y metadatos espaciales 360 (`sv3d`, `st3d`, XMP GSpherical).
- `docs/spec/` — **Fuente de verdad consolidada** para implementar la nueva app (`osv-container-spec.md`, `calibration-imu-spec.md`, `app-requirements.md`).
- `docs/architecture/` — Diseño técnico de la nueva app editora (stack, módulos, pipeline GPU/video).
- `samples/` — Muestras locales (`.osv`, exportaciones oficiales, APKs/IPAs/binarios). **Ignorado en Git**; catalogar solo metadatos en `samples/README.md`.
- `external/` — Repositorios externos clonados localmente (como `external/rea/`, *Reverse Engineer Anything*). **Ignorado en Git** salvo `external/README.md`.
- `research/` — Scripts exploratorios (`scripts/`) y volcados temporales (`dumps/`).
- `tools/` — Utilidades CLI reutilizables del proyecto (inspectores `.osv`, extractores).
- `app/` — Código fuente de la nueva aplicación editora de video 360°.

## 4. Reglas de rigor en ingeniería inversa
- **Usa REA cuando aporte evidencia**. Para investigar binarios y flujos de DJI Studio, consulta [la guía local de REA](external/README.md) y usa sus capacidades de inspección o decompilación aplicables.
- **Distingue hechos de hipótesis**: etiqueta claramente `[VERIFICADO]` (observado directamente en una muestra, binario o ejecución), `[HIPÓTESIS]` o `[PENDIENTE]`.
- **Cita evidencia concreta**: incluye offsets hexadecimales, FourCCs de átomos, nombres de pistas/símbolos, o el ID de muestra de `samples/README.md` en cada hallazgo.
- **No contamines `docs/spec/`**: solo pasa a `docs/spec/` aquello validado con muestras o código; mantén la exploración bruta en `docs/reverse/`.
- **Protege Git de archivos pesados**: nunca fuerces el seguimiento de `.osv`, `.mp4`, `.apk`, `.ipa`, `.so` o volcados binarios.

## 5. Protocolo de continuidad (al avanzar o cerrar sesión)
Cuando completes un bloque relevante de análisis, tomes una decisión de arquitectura o implementes un avance importante:
- Usa la skill `.agents/skills/document-finding/SKILL.md` para registrar hallazgos técnicos en `docs/reverse/` o `docs/spec/`.
- Usa la skill `.agents/skills/session-handoff/SKILL.md` para actualizar `docs/context/PROJECT_STATE.md`, `DECISIONS.md` y `OPEN_QUESTIONS.md` antes de terminar.
