# ReverseDJI — Editor de Video 360 (.osv)

Proyecto de ingeniería inversa y reconstrucción de una aplicación para editar archivos `.osv` de video 360° (ecosistema DJI).

## Objetivo
1. **Entender e ingeniar a la inversa** el formato `.osv` (contenedor, pistas de video dual-fisheye, audio, telemetría IMU/giroscopio, calibración de lentes y metadatos propietarios) y los flujos clave de la app original.
2. **Consolidar especificaciones verificadas** en `docs/spec/`.
3. **Reconstruir una aplicación moderna y mantenible** en `app/` para visualizar, estabilizar, reencuadrar (reframe), editar y exportar videos 360° a partir de archivos `.osv`.

## Mapa del repositorio

```text
ReverseDJI/
├── AGENTS.md                   # Reglas y protocolo de contexto automático para agentes IA
├── .agents/skills/             # Flujos de trabajo reutilizables (handoff entre chats, registro de hallazgos)
├── docs/
│   ├── context/                # Memoria viva del proyecto (estado, decisiones, dudas abiertas, glosario)
│   ├── reverse/                # Notas e investigación de ingeniería inversa por área
│   ├── spec/                   # Especificaciones consolidadas y verificadas (fuente de verdad)
│   └── architecture/           # Diseño técnico de la nueva aplicación editora
├── samples/                    # Muestras locales (.osv, exportaciones de referencia, binarios; ignorados en Git)
├── external/                   # Repositorios externos de apoyo (p. ej. external/rea; ignorados en Git)
├── research/                   # Scripts exploratorios PoC y dumps de inspección
├── tools/                      # Utilidades CLI o inspectores reutilizables del proyecto
└── app/                        # Código fuente de la nueva aplicación editora 360
```

## Cómo retomar el proyecto en cualquier chat
Cualquier asistente que abra este repositorio lee automáticamente `AGENTS.md` y consulta `docs/context/PROJECT_STATE.md`.
Para mantener la continuidad:
1. Revisa [PROJECT_STATE.md](docs/context/PROJECT_STATE.md) al iniciar una sesión.
2. Documenta nuevos hallazgos en `docs/reverse/` y consolida lo verificado en `docs/spec/`.
3. Al cerrar una sesión de trabajo, actualiza `docs/context/PROJECT_STATE.md` (y `DECISIONS.md` / `OPEN_QUESTIONS.md` si aplica).
