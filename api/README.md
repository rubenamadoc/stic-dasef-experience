# API de DASEF Experience

Backend en Rust de la demo. Recoge la lógica que hoy vive en el frontal (`src/demo.ts`, `planning.ts`, `field.ts`) y la convierte en un servicio con persistencia, autenticación y un planificador en segundo plano. Cubre:

- **Avisos**: alta, consulta y la máquina de estados completa, desde la recepción hasta el cierre con parte. Admite cinco tipos: normal, urgente, guardia, bricolaje y directo.
- **Chatbot**: interpreta los mensajes del cliente para negociar la cita. Es un motor de reglas propio (`RuleBasedChat`), sin servicios de pago, detrás del trait `ChatEngine` para poder sustituirlo.
- **Alertas**: plazos vencidos o en riesgo, escalado de guardias, propuestas pendientes de aprobar y avisos sin plan viable.
- **Integraciones**: consulta de siniestros en portales de aseguradoras, con un proveedor simulado y un adaptador REST de ejemplo. Ver [docs/integrations.md](docs/integrations.md).

La flota (furgonetas, repostajes y mantenimiento) aún no está en la API.

## Arranque

Requisitos: Rust estable con edición 2024 (probada con 1.100) y PostgreSQL 14 o posterior.

```bash
cd api
cp .env.example .env        # y sustituye los tokens y DATABASE_URL
cargo run
```

Al arrancar, la API:

1. Aplica las migraciones (`migrations/`).
2. Crea el espacio de trabajo si no existe. Con `DEMO_MODE=true` siembra los cinco avisos de la demo.
3. Lanza el planificador, que aplica plazos, relevos de guardia y resúmenes.

Se detiene de forma ordenada con Ctrl+C o SIGTERM.

Todas las variables están en [`.env.example`](.env.example). La configuración se valida al arrancar: si falta algo o un valor no es válido, la API no arranca e indica qué variable falla.

## Arquitectura

```
http (router, DTOs, validación, roles)
  └─ service (casos de uso, visibilidad por actor, paso del tiempo)
       ├─ domain (reglas puras: máquina de estados, agenda, chatbot, alertas)
       └─ store (PostgreSQL | memoria)
integrations (proveedores externos, independiente del dominio)
```

- **Dominio puro**: cada acción devuelve `Result<Draft, Rejection>` con el nuevo estado y el historial y los mensajes añadidos. El dominio no hace E/S, así que se prueba sin base de datos.
- **Escrituras serializadas**: `Store::update` carga el espacio de trabajo, aplica el cambio y lo guarda en una única transacción bajo un *advisory lock*. Cumple el mismo papel que los Web Locks del frontal. El historial, los mensajes y los partes son tablas de solo inserción.
- **Tiempo simulado**: la demo transcurre del lunes 14 al miércoles 16 de diciembre de 2026. El reloj de la agenda empieza a las 12:05 del lunes y avanza con el tiempo real. Los instantes se exponen en RFC 3339 (UTC) y las franjas en día y minuto de la agenda, como en el frontal.
- **Errores**: todos los errores tienen la forma `{"error": {"code": "...", "message": "..."}}`. Los detalles internos (SQL, proveedores) solo aparecen en las trazas.
- **Trazas**: cada petición abre un span con `request_id`, que es la cabecera `x-request-id` (generada si no llega y devuelta en la respuesta), junto con el método, la ruta y el actor. Nunca se registran cabeceras, tokens ni cuerpos.

## Autenticación y roles

Cada petición a `/api/v1` lleva `Authorization: Bearer <token>`. Los tokens se asignan a actores en `API_TOKENS`.

| Actor | Ve | Puede |
|---|---|---|
| `oficina` | todos los avisos | todas las acciones de oficina, alta de avisos, coger un aviso en nombre de un trabajador, configurar guardias, reiniciar la demo |
| `direccion` | todos los avisos | consultar, fijar la hora del resumen de guardia, consultar integraciones |
| `canal` | todos los avisos | enviar los mensajes del cliente al chatbot (`POST .../conversacion`) |
| trabajador (`marcos`, `elena`) | sus trabajos y los que puede coger | avanzar fases, cerrar parte, responder a la guardia, coger avisos |

Si un trabajador pide un aviso que no puede ver, recibe 404, no 403, para no revelar que existe.

## Endpoints

| Método | Ruta | Descripción |
|---|---|---|
| GET | `/health` | Proceso vivo (sin token). |
| GET | `/health/ready` | Base de datos accesible (sin token). |
| GET / POST | `/api/v1/avisos` | Listado visible para el actor / alta (oficina). |
| GET | `/api/v1/avisos/{id}` | Detalle con datos derivados: plazo, riesgo, siguiente paso y franja sugerida. |
| POST | `/api/v1/avisos/{id}/acciones` | Acción de la máquina de estados (ver abajo). |
| GET | `/api/v1/avisos/{id}/historial` | Historial del aviso. |
| GET / POST | `/api/v1/avisos/{id}/conversacion` | Conversación (los trabajadores solo ven los mensajes dirigidos a ellos) / mensaje del cliente al chatbot. |
| GET | `/api/v1/avisos/{id}/parte` | Parte completo con fotos y firma. |
| GET | `/api/v1/alertas` | Alertas de los avisos visibles, por gravedad. |
| GET | `/api/v1/trabajadores` | Trabajadores y su estado. |
| GET | `/api/v1/agenda` | Días y entradas de la agenda. |
| GET / PUT | `/api/v1/guardias/configuracion` | Configuración de guardias. |
| PUT | `/api/v1/guardias/resumen` | Hora del resumen de guardia (`{"minute": 480}`). |
| POST | `/api/v1/demo/reinicio` | Vuelve al estado inicial (solo con `DEMO_MODE=true`). |
| GET | `/api/v1/integraciones` | Proveedores externos registrados. |
| GET | `/api/v1/integraciones/{id}/salud` | Comprobación de salud de un proveedor. |
| GET | `/api/v1/aseguradoras/{id}/siniestros/{referencia}` | Siniestro del portal de una aseguradora. |

Las acciones se envían como `{"type": "...", ...}`:

| `type` | Quién | Cuerpo adicional |
|---|---|---|
| `accept`, `reject`, `call`, `approve`, `return`, `retry`, `reorganize`, `simulateTimeout` | oficina | — |
| `duration` | oficina | `delta`: múltiplo de 15 entre -105 y 105 |
| `worker` | oficina | `worker`: `auto` o un trabajador |
| `modify` | oficina | `slot`: `{day, start, duration, worker}` |
| `claim` | trabajador u oficina | `worker` (solo oficina) |
| `advance` | trabajador asignado | — |
| `close` | trabajador asignado | `report`: `{notes, result, materials, observations?, photos[], signature? \| justification?}` |
| `guardReply` | trabajador de guardia | `accepted`: booleano |

Una acción que no corresponde a la fase actual devuelve 409. Un parte o una configuración no válidos devuelven 422, y actuar sobre un trabajo ajeno devuelve 403.

## Verificación

```bash
cargo fmt --all -- --check
cargo clippy --all-targets --all-features -- -D warnings
cargo test --all-features
cargo build --release
```

`tests/postgres.rs` solo se ejecuta si `TEST_DATABASE_URL` apunta a una base de datos de pruebas. Cada test crea y borra su propio esquema temporal. Por ejemplo:

```bash
docker run -d --rm --name dasef-pg -e POSTGRES_PASSWORD=pruebas -p 127.0.0.1:55432:5432 postgres:17
TEST_DATABASE_URL=postgres://postgres:pruebas@127.0.0.1:55432/postgres cargo test --test postgres
```
