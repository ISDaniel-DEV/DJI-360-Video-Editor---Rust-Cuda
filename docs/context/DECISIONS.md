# Registro de Decisiones (`DECISIONS`)

Decisiones técnicas, de alcance y arquitectura (formato ADR ligero). Cualquier chat futuro debe respetar estas decisiones salvo que se revisen explícitamente con el usuario.

---

## ADR-001: Separación estricta entre investigación (`docs/reverse/`), especificación (`docs/spec/`) e implementación (`app/`)
- **Fecha**: 2026-12-11
- **Estado**: Aceptada
- **Contexto**: En ingeniería inversa abundan las hipótesis temporales y pruebas descartadas que no deben mezclarse con la verdad verificada ni con el código final de producción.
- **Decisión**:
  - `docs/reverse/` guarda notas exploratorias, hipótesis y volcados por subsistema.
  - `docs/spec/` contiene únicamente formatos, esquemas y requisitos validados.
  - `research/` aloja PoCs desechables; `tools/` utilidades reutilizables; `app/` el editor final.
- **Consecuencias**: Cualquier nuevo chat sabe exactamente dónde leer la especificación fiable (`docs/spec/`) sin tener que reinterpretar notas experimentales antiguas.

## ADR-002: Exclusión de muestras multimedia y binarios del historial de Git
- **Fecha**: 2026-12-11
- **Estado**: Aceptada
- **Contexto**: Los archivos `.osv`, exportaciones 360° y paquetes de app (APK/IPA/ejecutables) pesan cientos de MB o varios GB.
- **Decisión**: Ignorar todo binario multimedia y ejecutable en `.gitignore` y mantener únicamente un catálogo descriptivo en `samples/README.md`.
- **Consecuencias**: El repositorio es ligero, versionable y portable entre máquinas y chats, aunque los archivos de `samples/` deben mantenerse localmente fuera de Git.

## ADR-003: Uso de `morluto/rea` en `external/rea/` como toolkit de ingeniería inversa (ignorado en Git)
- **Fecha**: 2026-12-11
- **Estado**: Aceptada
- **Contexto**: Para analizar la app original de DJI (binarios nativos, APK/desktop/Electron, shaders y SDKs) se requiere un toolkit estructurado de ingeniería inversa.
- **Decisión**: Clonar `https://github.com/morluto/rea.git` en `external/rea/` e ignorar `external/*` (excepto `external/README.md`) en `.gitignore` para evitar submódulos o repositorios anidados sucios en el historial de `ReverseDJI`.
- **Consecuencias**: Cualquier sesión dispone localmente de `external/rea/` sin sobrecargar el repositorio principal.

## ADR-004: Lenguaje principal de la nueva app editora: Rust (`app/`)
- **Fecha**: 2026-12-11
- **Estado**: Aceptada
- **Contexto**: El editor 360° requiere alto rendimiento en demuxing, integración IMU, renderizado GPU en tiempo real y exportación offline.
- **Decisión**: Construir la nueva aplicación en `app/` usando **Rust**.
- **Consecuencias**: Se priorizan crates de Rust para el pipeline nativo (FFmpeg/FFI o demuxer MP4 propio, UI/render GPU y bindings CUDA), manteniendo modularidad estricta entre backend de cómputo y frontend UI.

## ADR-005: Backend de aceleración seleccionable (CUDA + alternativa no-CUDA)
- **Fecha**: 2026-12-11
- **Estado**: Aceptada
- **Contexto**: El usuario quiere aprovechar aceleración completa por **CUDA** (tomando como referencia el enfoque de `https://github.com/Kemerd/OpenOSV`, pensado como plugin para otros editores), pero también poder elegir un modo **no-CUDA** (portátil en hardware sin NVIDIA).
- **Decisión**: Diseñar la arquitectura de `app/` con un *trait* / interfaz común de pipeline GPU/cómputo que permita elegir en tiempo de ejecución o configuración entre:
  1. **Backend CUDA**: decodificación hardware + kernels CUDA de proyección/stitching/stabilización/color + codificación NVENC/FFmpeg.
  2. **Backend No-CUDA**: renderizado portátil (`wgpu` / Vulkan / DX12 / OpenGL compute-fragment shaders + CPU/FFmpeg fallback).
- **Consecuencias**: Las fórmulas de calibración, proyección fisheye -> equirectangular/reframe y matemáticas IMU deben definirse de forma agnóstica en `docs/spec/` para garantizar paridad visual entre ambos backends.

