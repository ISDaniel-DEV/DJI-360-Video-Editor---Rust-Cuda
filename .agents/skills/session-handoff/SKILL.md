---
name: session-handoff
description: >-
  Updates the living project context files in docs/context/ so any future chat
  immediately understands the current state, recent discoveries, decisions, and
  next steps for ReverseDJI. Use at the end of a work session, after a major
  milestone, or when the user asks to save/update project context.
---

# Session Handoff (Actualización de Contexto)

Mantén la memoria viva del proyecto sincronizada para que el próximo chat arranque sin pérdida de contexto.

## Archivos a revisar y actualizar

1. [docs/context/PROJECT_STATE.md](../../../docs/context/PROJECT_STATE.md)
   - Actualiza la fecha de última actualización y la **Fase actual**.
   - Resume en **Progreso reciente** lo que se verificó, construyó o descartó en esta sesión (con enlaces a los archivos modificados).
   - Mantén actualizada la lista de **Próximos pasos inmediatos** (máximo 3-5 acciones concretas y priorizadas).
   - Actualiza **Bloqueos / Dependencias** si falta alguna muestra, binario o decisión del usuario.

2. [docs/context/DECISIONS.md](../../../docs/context/DECISIONS.md)
   - Si se tomó una decisión técnica o de alcance (por ejemplo: stack de `app/`, formato de trabajo, alcance del MVP), añade una entrada numerada (`ADR-XXX`) con contexto, decisión y consecuencias.

3. [docs/context/OPEN_QUESTIONS.md](../../../docs/context/OPEN_QUESTIONS.md)
   - Marca como resueltas las preguntas respondidas (enlazando dónde quedó documentada la respuesta) y añade nuevas incógnitas descubiertas.

4. [samples/README.md](../../../samples/README.md)
   - Si el usuario añadió nuevas muestras locales en `samples/`, registra su identificador, origen, características técnicas y qué se probó con ellas (sin subir binarios a Git).

## Criterio de calidad
- Mantén `PROJECT_STATE.md` conciso y escaneable (idealmente < 120 líneas): los detalles técnicos profundos deben vivir en `docs/reverse/` o `docs/spec/`, enlazados desde `PROJECT_STATE.md`.
- Verifica que todas las afirmaciones reflejen evidencia real observada (`[VERIFICADO]`) o estén marcadas como `[HIPÓTESIS]`.
