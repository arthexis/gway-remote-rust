# GWay Remote Rust — corte de diseño posterior a #18

Base integrada en main: `308795180640d854342c26095a71e069c2a824cb`.
[PR #18](https://github.com/arthexis/gway-remote-rust/pull/18) y
[CI del commit integrado 52427437457](https://github.com/arthexis/gway-remote-rust/actions/runs/52427437457):
4/4 en verde y 140 pruebas. Baseline Python:
`0731157f7281f8be82d7766f3c5ebc1bc39cd50f`.

## Integrado en el repositorio

- R0–R2d incorporan contratos tipados, codecs compatibles, política de autoridad,
  adaptadores Unix de lectura, enrollment y pins. El transporte aún debe
  verificar el peer real. Un tipo `AuthenticatedNodeCall` no sustituye ese paso.
- R3a–R3c.2a más #16–#18 consolidan reserva, claim de despacho único,
  reconciliación, recuperación por cursor y proyección histórica pura. El
  esquema 8 está integrado y sin despliegue. Conserva el payload completo
  privado y su digest SHA-256. El acceso explícito comprueba identidad actual
  y digest. Consultas ordinarias y vistas públicas del modelo excluyen el texto.
- `node_exec.become` es opcional y estrictamente booleano, con valor por defecto
  false. False preserva el digest Python. True queda ligado a un dominio
  versionado y a la ruta administrada existente. La ruta legacy y el claim
  elevado lo rechazan hasta disponer de transporte/runtime capaz.
- Bajo `auto`, el binding concreto debe cumplir los mínimos efectivos de
  runtime y memoria al construir la reserva autenticada y validar el recibo.
  Con 240 s/256 MiB, standard/extended v2 se rechazan por sus 128 MiB; v3
  puede cumplir. V2 sigue siendo válido con 240 s/128 MiB. Esta comprobación
  no mide la capacidad disponible del nodo.

- El esquema 8 añade `legacy_exit_code`, i32 opcional obtenido de resultados
  terminales legados correlacionados. No inventa código histórico ni lo
  borra por expiración. La intención elevada sólo puede quedar reservada o
  vencida antes del despacho, con controles en SQL, apertura y lectura.

## Preview y límites de la evidencia

[PR #19](https://github.com/arthexis/gway-remote-rust/pull/19) revisa el esquema
9 desde el commit de implementación `5195b0ba6043da055ca371761f0b7c21f06d876c`.
`node_exec` acepta `cwd` y `envs` como datos privados tipados. Sólo un
contexto no vacío añade un sufijo JSON versionado al digest; omitir ambos
campos o enviar sólo `envs={}` conserva la identidad histórica. La ruta
administrada existente es requisito para usar contexto. El esquema guarda
`context_json` junto al comando privado. Las vistas sólo muestran
`context_requested`; la lectura explícita comprueba owner y digest.

El tipo conserva el texto de la ruta absoluta y distingue `Posix` de
`WindowsDrive`. Una ruta POSIX rechaza barras inversas, incluidos los prefijos
mixtos de UNC/dispositivo. Una ruta Windows requiere unidad absoluta y
admite ambos separadores internos. El runtime deberá comprobar que el estilo
coincida con el sistema operativo destino y verificar el directorio antes
del lanzamiento. La ruta legacy y el claim actual rechazan un contexto no vacío.
SQL, apertura y lectura limitan esos IDs a reserva o vencimiento sin despacho.
Consultar [los checks de la PR](https://github.com/arthexis/gway-remote-rust/pull/19/checks)
para el head exacto de revisión.

El ledger permite pruebas sintéticas de lifecycle y el proyector histórico
conserva sólo evidencia aportada por su entrada validada. Falta el adaptador
que lea y coteje la base Python, el staging, la verificación integral y el
rollback. Un estado terminal histórico no crea un recibo autenticado ni una
solicitud de cancelación. CI y los diagramas de diseño no certifican las
combinaciones desplegadas. No se ha habilitado despacho elevado, receptor
Rust, SSH real ni corte de producción en este punto.

## Decisiones de diseño pendientes de implementación

- **Versioned budget policy (R5/R6/R7)**. The proposed future default is
  `standard`: 60 s, 128 MiB and one slot. There is no separate `basic` profile
  in this decision. Future `extended` absorbs today's expanded profiles and
  negotiates up to 900 s and 1 GiB, reserving only the agreed resources.
  `auto` remains a selector. Translate by wire version and negotiated values;
  legacy `standard` continues to mean 300 s, with 512 MiB in v3 or 128 MiB in
  v2. Never reinterpret the historical label or a stored digest. This
  vocabulary and negotiation are future design.
- **Operaciones de archivo en evaluación**. Priorizar un contrato tipado
  de `node_file` para lectura por rango de líneas, límite de bytes y digest,
  reutilizando los contratos existentes de lectura, subida y descarga.
  Evaluar creación, reemplazo, append y patch como métodos explícitos,
  con SHA esperado cuando corresponda, escritura atómica donde aplique y
  recibo correlacionado. Reutilizar la autoridad y el lifecycle existentes.
  Distinguir lectura, transformación en pipe, escritura por redirección o
  heredoc y salida diagnóstica. Esta última debe quedar en los resultados
  estructurados de `node_exec`. Probar equivalencia de efecto y de salida
  antes de sustituir operaciones de shell.
- **Operaciones genéricas en evaluación**. Priorizar consultas de sólo
  lectura de systemd en `node_control`, con verbos tipados y ownership
  explícito; las operaciones de proveedor tienen su propio contrato.
  `node_py` reutilizaría ejecución, presupuesto y autoridad.
  `node_sql` empezaría por un piloto SQLite parametrizado de sólo lectura,
  limitado a bases registradas y resultados acotados.
  `node_proxy` evaluaría encaminamiento a destinos registrados, verificables
  y correlacionados con el request, con el mismo contrato y autoridad.
  Evidencia privada podrá orientar el diseño; las cifras e historiales
  permanecerán fuera del repo.
- **Proceso y tiempo (R6/R7)**. El nodo verifica la identidad del proceso
  (Linux PID/boot/start o unidad/invocation y pidfd mientras viva; Windows
  handle/Job Object y PID/creación/sesión) antes de atribuir una señal o
  salida. Deadline y cancelación se procesan por eventos. Solicitar cancelar
  y observar el desenlace son eventos distintos; el reloj del gateway
  no certifica muerte ni ejecución. Recuperar sin reenviar órdenes dudosas.
- **Resultado y motivo (R6/R7)**. A partir del código legado opcional en preview,
  separar el resultado nativo, exit code observado
  o señal (o evidencia desconocida), y motivo tipado de deadline,
  cancelación, OOM u otro fallo. Correlacionar OOM con evidencia del OS y
  la identidad de proceso/ejecución; evitar deducirlo de un código genérico.
  Persistir sólo transiciones significativas y evidencia verificada.
- **Reporte histórico agregado (pendiente)**. Diseñar lecturas por
  intervalo, versión de clasificador y categorías permitidas, separando
  estados del ledger de desenlaces verificados. Medir latencia de admisión,
  lanzamiento y cancelación sin agregar escrituras rutinarias al camino
  crítico. Los reportes no exponen texto, argumentos ni datos privados.
- **Diagnóstico (R6/R7/R12)**. Logs rutinarios acotados en memoria; errores
  accionables y sanitizados durables con presupuesto, deduplicación y
  retención explícitos. Nunca volcar comandos, tokens o salida privada en
  diagnósticos. Separar el journal de errores del ledger de lifecycle.

## Flujos que se deben contrastar antes de cada revisión

1. Authority y peer actual → binding de owner/payload/presupuesto/privilegio.
2. Reserva durable → claim único → entrega probada, rechazo tipado o
   incertidumbre; sin reenvío automático.
3. Reconciliación con la misma identidad → evento append-only únicamente
   ante cambios de estado/evidencia → `request_current` / `request_history`.
4. R4/R6/R7 objetivo → prueba de capacidad del peer y OS → eventos verificados
   de proceso, deadline, cancelación, OOM y salida (trabajo futuro).

Fuentes: [arquitectura](architecture.md), [autoridad](authority.md),
[ledger](ledger.md), [modelo](data-model.md), [migración](migration.md),
[DDL](../crates/remote-ledger/src/schema.sql) y
[validación de presupuesto](../crates/remote-protocol/src/gateway.rs).
