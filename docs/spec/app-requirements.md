# Requisitos de la Nueva Aplicación Editora 360 (`app-requirements`)

> **Estado**: Borrador inicial — pendiente de validar prioridades con el usuario.

## 1. Objetivo de producto
Reconstruir una aplicación rápida, fiable y controlable para abrir, visualizar, editar y exportar archivos `.osv` de video 360°.

## 2. Alcance por fases (propuesta inicial)

### MVP (Fase 1 — Lectura, stitching y exportación básica)
- [ ] Abrir y validar archivos `.osv` locales (lectura de tracks, metadatos y calibración).
- [ ] Reproductor 360° interactivo en tiempo real (arrastrar yaw/pitch, zoom/FOV, vista equirectangular vs perspectiva).
- [ ] Stitching dual-fisheye a esfera 360° con blending básico en la costura.
- [ ] Recorte temporal (trim In/Out) y exportación a MP4 equirectangular 360° con metadatos espaciales (`sv3d` / GSpherical).

### Fase 2 — Estabilización y Reframe
- [ ] Estabilización por IMU/giroscopio y nivelación de horizonte (*Horizon Lock*).
- [ ] Línea de tiempo con keyframes de reencuadre (yaw, pitch, roll, FOV, curvas de easing).
- [ ] Exportación plana (16:9, 9:16, 1:1) desde keyframes 360°.

### Fase 3 — Calidad visual y flujo avanzado
- [ ] Color grading / LUTs (p. ej. D-Log M a Rec.709).
- [ ] Ajuste fino de costura / *optical flow* / audio espacial o direccional.
- [ ] Proyectos guardables, cola de exportación y presets.

## 3. Plataforma y restricciones técnicas
- **Lenguaje de implementación**: **Rust** (`ADR-004`).
- **Sistema operativo objetivo**: Windows x64 como prioridad inicial (con portabilidad deseable vía Rust/wgpu).
- **Aceleración GPU seleccionable (`ADR-005`)**:
  - **Modo CUDA**: ejecución completa en GPU NVIDIA (decodificación, stitching, estabilización/reframe y exportación acelerada), inspirado en la arquitectura de [Kemerd/OpenOSV](https://github.com/Kemerd/OpenOSV).
  - **Modo No-CUDA**: alternativa portátil (p. ej. `wgpu` sobre Vulkan/DX12/Metal + fallback CPU/FFmpeg) seleccionable por el usuario.
- **Framework UI en Rust**: `[PENDIENTE — p. ej. egui/wgpu, iced, Slint o Tauri]`
