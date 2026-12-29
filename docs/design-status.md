# GWay Remote Rust — corte de diseño posterior a #17

Base integrada en main: `1e2cb6d560b100094c753e7f04e69a4a30ff073a`.
[PR #17](https://github.com/arthexis/gway-remote-rust/pull/17),
[CI de revisión 52423275991](https://github.com/arthexis/gway-remote-rust/actions/runs/52423275991):
4/4 en verde (lint, Linux x64 y ARM64, Windows x64), 134 pruebas del workspace
en Linux. [CI del commit integrado 52423790242](https://github.com/arthexis/gway-remote-rust/actions/runs/52423790242):
4/4 en verde. Baseline Python: `0731157f7281f8be82d7766f3c5ebc1bc39cd50f`.

## Integrado en el repositorio

- R0–R2d incorporan contratos tipados, codecs compatibles, política de autoridad,
  adaptadores Unix de lectura, enrollment y pins. El transporte aún debe
  verificar el peer real. Un tipo `AuthenticatedNodeCall` no sustituye ese paso.
- R3a–R3c.2a más #16 y #17 consolidan reserva, claim de despacho único,
  reconciliación, recuperación por cursor y proyección histórica pura. El
  esquema 7 está integrado y sin despliegue. Conserva el payload completo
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

## Preview y límites de la evidencia

[PR #18](https://github.com/arthexis/gway-remote-rust/pull/18) is the schema 8
preview at implementation commit `7b30cff09fa0417d05f92113d8555f92ee51dde7`.
It adds nullable `legacy_exit_code` to events and both nonmaterialized views.
Only a correlated legacy terminal result can introduce an observed signed
32-bit code in the Rust API. Missing code, cancellation status, expiry, and
legacy import cannot invent or erase one; contradictory codes are rejected.
Code availability is independent of terminal evidence rank. This field does
not encode a termination reason, a verified process identity, or a future
platform-native outcome. See the [PR checks](https://github.com/arthexis/gway-remote-rust/pull/18/checks)
for the exact review head.

En el esquema 8 en revisión, `become=true` sólo admite `reserved` y
`expired_before_dispatch`. El trigger SQL, la verificación al reabrir y la
lectura de estado aplican este límite. Una reserva elevada puede vencer sin
claim; el vencimiento no aporta código de salida ni evidencia de ejecución.
R4/R6 deberán acreditar elevación efectiva antes de ampliar este contrato.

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
- **Host control (evaluation only)**. Evaluate `node_control` for generic
  systemd operations with a bounded verb and target contract, current
  authority, ownership rules and outcome evidence. Provider-specific
  lifecycle remains with the provider. Evaluate `node_py` through the same
  executor, budgets and lifecycle. Refine the conservative unclassified
  category before making a feature or ownership decision. Keep raw histories
  and operational figures private.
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
