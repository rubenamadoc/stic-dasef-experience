# Integraciones con APIs externas

La capa de integración (`src/integrations/`) conecta APIs de terceros, por ejemplo portales de siniestros de aseguradoras, y expone sus servicios a través de nuestra API con DTOs propios. Añadir un proveedor consiste en implementar un trait, registrarlo y configurarlo. No hay que tocar el router ni el núcleo.

## Piezas

| Fichero | Responsabilidad |
|---|---|
| `provider.rs` | Trait `ExternalProvider` (`id`, `kind`, `health_check`, `capabilities`) y capacidades tipadas como `InsurerClaims`. También los DTOs propios (`ExternalClaim`) y los newtypes validados (`ProviderId`, `ClaimReference`). |
| `registry.rs` | `ProviderRegistry`: proveedores indexados por id. Se construye al arrancar desde la configuración (`from_config`) y vive en `AppState`. |
| `client.rs` | `HttpClient` compartido. Incluye timeouts de conexión y de petición, pool de conexiones y no sigue redirecciones. Reintenta con backoff exponencial y jitter **solo en métodos idempotentes**, respetando `Retry-After`. Añade un circuit breaker y un límite de peticiones por proveedor, y lee los cuerpos con un tamaño máximo. |
| `config.rs` | Configuración por proveedor desde variables de entorno. Los secretos se guardan en `SecretString`, que no aparece en `Debug` ni en las trazas. |
| `error.rs` | `IntegrationError` y su traducción a 502/503/504/429/404. El cliente solo recibe un código estable y un mensaje genérico, nunca el cuerpo, las cabeceras ni las trazas del proveedor. |
| `layers.rs` | Límite de peticiones por actor para las rutas de integración. |
| `routes.rs` | Endpoints tipados: `/api/v1/integraciones`, `/api/v1/integraciones/{id}/salud` y `/api/v1/aseguradoras/{id}/siniestros/{referencia}`. Solo pueden usarlos oficina y dirección. |
| `providers/` | Implementaciones: `MockInsurer` (datos ficticios en memoria) y `RestInsurer` (adaptador REST de ejemplo, con su contrato documentado en el módulo). |

No existe un proxy genérico hacia los proveedores, de forma deliberada. Cada operación expuesta es un endpoint tipado, así nuestro contrato no depende del proveedor y se evita el riesgo de SSRF y de fuga de credenciales.

## Configuración

```env
INTEGRATIONS=demo,horizonte            # proveedores activos
INTEGRATIONS_TIMEOUT_SECS=10           # timeout global de las rutas de integración
INTEGRATIONS_RATE_LIMIT_PER_MINUTE=60  # peticiones por minuto y actor

INTEGRATION_<ID>_KIND=mock|rest
INTEGRATION_<ID>_BASE_URL=https://...  # obligatorio para rest; sin credenciales ni query
INTEGRATION_<ID>_AUTH=none|api_key|bearer|oauth2
```

`<ID>` es el identificador en mayúsculas, con `-` cambiado por `_`.

| Autenticación | Variables |
|---|---|
| `api_key` | `INTEGRATION_<ID>_API_KEY_HEADER` (por defecto `x-api-key`), `INTEGRATION_<ID>_API_KEY` |
| `bearer` | `INTEGRATION_<ID>_BEARER_TOKEN` |
| `oauth2` | client credentials: `INTEGRATION_<ID>_OAUTH_TOKEN_URL`, `_OAUTH_CLIENT_ID`, `_OAUTH_CLIENT_SECRET`, `_OAUTH_SCOPE` (opcional). El token se guarda en caché hasta 30 s antes de caducar y se descarta si el proveedor responde 401. |

| Ajuste del cliente | Variable | Por defecto |
|---|---|---|
| Timeout de conexión | `INTEGRATION_<ID>_CONNECT_TIMEOUT_MS` | 2000 |
| Timeout de petición | `INTEGRATION_<ID>_REQUEST_TIMEOUT_MS` | 5000 |
| Reintentos (máx. 10) | `INTEGRATION_<ID>_MAX_RETRIES` | 2 |
| Backoff base / máximo | `INTEGRATION_<ID>_RETRY_BASE_MS` / `_RETRY_MAX_MS` | 100 / 2000 |
| Límite hacia el proveedor | `INTEGRATION_<ID>_RATE_LIMIT_PER_SEC` | sin límite |
| Circuit breaker (0 = desactivado) | `INTEGRATION_<ID>_CIRCUIT_FAILURES` / `_CIRCUIT_OPEN_SECS` | 5 / 30 |

## Errores

| Situación | `IntegrationError` | HTTP | `error.code` |
|---|---|---|---|
| El proveedor no responde a tiempo | `Timeout` | 504 | `upstream_timeout` |
| No se puede conectar | `Unavailable` | 503 | `upstream_unavailable` |
| Circuito abierto | `CircuitOpen` | 503 | `upstream_circuit_open` |
| 5xx del proveedor | `UpstreamStatus` | 502 | `upstream_error` |
| Respuesta mal formada o que no supera la validación | `InvalidResponse` | 502 | `upstream_invalid_response` |
| Credenciales rechazadas | `Authentication` | 502 | `upstream_authentication` |
| Límite del proveedor o de nuestra API | `RateLimited` | 429 + `Retry-After` | `rate_limited` |
| Recurso inexistente en el proveedor | `NotFound` | 404 | `not_found` |
| Proveedor no registrado o sin esa capacidad | `UnknownProvider` / `Unsupported` | 404 | `unknown_provider` / `unsupported_operation` |

## Añadir un proveedor nuevo

1. **Implementa el adaptador** en `src/integrations/providers/<nombre>.rs`:
   - Un struct con su `ProviderId`, su `HttpClient` y su configuración.
   - `impl ExternalProvider`: `id()`, `kind()` (un nombre estable), `health_check()` y, si aporta siniestros, `insurer()` devolviendo `Some(self)`.
   - La capacidad correspondiente (`impl InsurerClaims`). Si el proveedor ofrece algo nuevo, define un trait de capacidad nuevo en `provider.rs` con un DTO propio, su accesor en `ExternalProvider` (con implementación por defecto `None`) y su entrada en `capabilities()`.
   - Deserializa la respuesta a structs privados y estrictos, valida longitudes y formatos, y copia los datos a nuestro DTO. No reenvíes nunca el JSON del proveedor tal cual.
   - Usa `HttpClient::send` + `HttpClient::check_status` + `HttpClient::read_json` para heredar timeouts, reintentos, circuit breaker y límite de tamaño.
2. **Exporta** el tipo en `providers/mod.rs`.
3. **Regístralo**: añade una variante a `ProviderKind` en `config.rs`, su valor en el parser de `INTEGRATION_<ID>_KIND` y su rama en `registry::instantiate`.
4. **Expón la operación** solo si es una capacidad nueva: añade un endpoint tipado en `routes.rs`. Las capacidades existentes ya funcionan con cualquier proveedor registrado.
5. **Tests** en `tests/integrations.rs` con `wiremock`: éxito, timeout, 5xx con reintentos, respuesta mal formada y autenticación.
6. **Documenta** las variables nuevas en `.env.example` (solo con valores de ejemplo).
