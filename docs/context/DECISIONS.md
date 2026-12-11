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
