# GWay Remote Rust — corte de diseño posterior a #31

Base integrada en main `3b0b5d9b1a68be00a55f3894398b73144e0df427`.
La rama de #31 registró 4/4 y 219 pruebas Linux antes de integrar.
[CI 52473777307](https://github.com/arthexis/gway-remote-rust/actions/runs/52473777307).
Baseline Python:
`0731157f7281f8be82d7766f3c5ebc1bc39cd50f`.

## Integrado en el repositorio

- R0–R2d incorporan contratos tipados, codecs compatibles, política de autoridad,
  adaptadores Unix de lectura, enrollment y pins. El transporte aún debe
  verificar el peer real. Un tipo `AuthenticatedNodeCall` no sustituye ese paso.
- R3a–R3c.2a más #16–#18 consolidan reserva, claim de despacho único,
  reconciliación, recuperación por cursor y proyección histórica pura. El
  esquema 9 está integrado y sin despliegue. Conserva el payload completo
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

## Contexto integrado en #19 y límites de la evidencia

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

El ledger permite pruebas sintéticas de lifecycle y el proyector histórico
conserva sólo evidencia aportada por su entrada validada. Un estado terminal histórico no crea un recibo autenticado ni una
solicitud de cancelación. CI y los diagramas de diseño no certifican las
combinaciones desplegadas. No se ha habilitado despacho elevado, receptor
Rust, SSH real ni corte de producción en este punto.

## Política nativa v1 integrada en #20

La [PR #20](https://github.com/arthexis/gway-remote-rust/pull/20) incorpora
una función pura en `remote-protocol`. El esquema 9, los argumentos legacy
y el despacho conservan su contrato. La [arquitectura](architecture.md)
detalla la selección y el [modelo](data-model.md) la persistencia futura.

## Copia offline integrada en #21

La [PR #21](https://github.com/arthexis/gway-remote-rust/pull/21) lee una
copia SQLite autónoma, exporta JSONL de verificación y coteja el manifiesto
previo al preparar un destino de esquema 9. Las pruebas usan datos sintéticos.
El [procedimiento](migration.md) exige una fuente protegida estable y un
destino nuevo. Quedan pendientes la instalación, la reconciliación integral,
los límites físicos del servicio y la reversión que conserve recibos nuevos.

## Comprobante offline integrado en #22

La [PR #22](https://github.com/arthexis/gway-remote-rust/pull/22) coteja la
copia original retenida y el destino confirmado con el manifiesto de confianza
previo. Exige exclusión del escritor y rechaza eventos posteriores. La
publicación atómica requiere enlaces físicos locales. En Windows queda
pendiente la barrera externa de persistencia del directorio. La evidencia
caduca al perder el control exclusivo de los archivos.

## Admisión integrada en #23

La [PR #23](https://github.com/arthexis/gway-remote-rust/pull/23) introduce
límites por sesión para el archivo principal y una muestra de espacio libre
antes de aceptar un ID nuevo. Una página adicional puede resultar insuficiente
para completar las transiciones pendientes. Antes de instalar, dimensionar y
ensayar el [margen de seguimiento](ledger.md) con el máximo previsto de
trabajos activos. La reversión del servicio con recibos posteriores sigue
pendiente.

## Margen de eventos integrado en #24

La [PR #24](https://github.com/arthexis/gway-remote-rust/pull/24), implementación
`eaed262b60b1cb6651017cd41aad4dadfec30bb9`, estima dentro de la transacción
los eventos pendientes de todos los trabajos. Incluye la cancelación y el
código de salida tardío tras vencer el resultado. En la prueba de 72/76 KiB
la admisión se cierra a tiempo para guardar el resultado. La estimación no
reserva bloques físicos. Ante un fallo de escritura se debe verificar el
estado durable y reconciliar sin repetir el despacho.

## Seguimiento legacy integrado en #25

La [PR #25](https://github.com/arthexis/gway-remote-rust/pull/25), implementación
`ed29159f58e3bb1958f9d10f9ef8c1dbed8de4ff`, introduce consultas de
resultado y cancelación con un canal confiable. Comprueba identidad, límites
y correlación. Una respuesta ambigua conserva el estado durable. La prueba
sintética no acredita un canal OpenSSH real. Quedan pendientes el adaptador,
el envío inicial y las combinaciones de componentes Python y Rust.

## Preparación local de OpenSSH integrada en #26

La [PR #26](https://github.com/arthexis/gway-remote-rust/pull/26), implementación
`d986bb5a060763c2ee2573790bdac40540b117f4`, vuelve a resolver la ruta Unix,
valida los archivos y prepara argumentos separados para el comando fijo.
El plan contiene rutas sensibles. La instalación debe permanecer protegida
y estable hasta que OpenSSH abra los archivos. Quedan pendientes el proceso,
la autenticación del par y la comprobación de autoridad en el canal real.

## Canal Linux OpenSSH integrado en #27

La PR #27 añade un proceso OpenSSH para consultar resultados y solicitar
cancelación sobre claims existentes. Conserva descriptores de los materiales,
comprueba el diagnóstico local de autenticación y verifica la autoridad
vigente antes de escribir. Usa el mismo plazo para las esperas de E/S y
recoge el proceso al abortar. Tras empezar el envío, un fallo deja la
observación incierta y el claim consumido. La compatibilidad del diagnóstico
se verificó con OpenSSH 10.0p2 en loopback y queda por validar con otros builds.

## Envío inicial integrado en #28

La PR #28 autentica el canal de envío, comprueba el vínculo y prepara el
mensaje antes de tomar el claim durable. Un segundo intento con el mismo ID
y vínculo obtiene el estado previo. Si se pierde el acuse, el claim sigue
consumido tras reiniciar. La evidencia de loopback cubre el emisor Rust y
el protocolo Python con un ejecutor simulado. La PR #29 ensaya la combinación inversa con el receptor Rust y un backend simulado.

## Receptor legacy Linux integrado en #29

La PR #29 valida una trama EOF en una sesión de comando forzado provista
por el servicio. Antes de invocar al backend coteja UID, nodo, operación
y espacio reservado de IDs. Deriva del mensaje original el nodo, ID y
perfil de la respuesta. Se verificaron once fixtures Python y nueve
intercambios OpenSSH desde Python a Rust en loopback. La deduplicación
durable y la cancelación del proceso pertenecen al backend pendiente.

## Adaptador durable del receptor integrado en #30

La PR #30 confirma vínculo, carga privada y claim en una transacción antes
de llamar al ejecutor. Un fallo posterior conserva el claim y permite
consultar con la identidad original. En loopback, quince llamadas Python
a Rust con OpenSSH produjeron tres inicios simulados. La corrección conserva la expiración en
el recibo al recibir salida tardía y
guarda el código de salida como evidencia interna. Se comprobó tras reabrir
para ordinario, v2 y v3. La recuperación de procesos reales sigue pendiente
del runtime.

## Supervisor Linux de hijo directo integrado en #31

La PR #31 liga la solicitud al PID, el arranque, los ticks de inicio y
el namespace. El pidfd vincula la señal al hijo verificado. Se conserva el
código o señal observados por separado del motivo local de parada. Un
registro coincidente permite observar una tarea viva tras reabrir. La
integración con ledger, la recuperación de salidas y la contención de
descendientes siguen pendientes.

## Evidencia nativa del proceso en revisión

La PR #32 propone schema 10 con evidencia privada ligada a eventos de
despacho y terminación. Un fallo tras el arranque puede dejar el claim
consumido sin evidencia de identidad. La observación tras reabrir no
recupera el wait del padre anterior. Se cerraron los hallazgos de
inmutabilidad y expiración. REPLACE y UPSERT se rechazan antes de tocar
la evidencia existente. La recuperación conserva
la expiración y guarda el wait tardío como evidencia interna. Continúan
pendientes el receptor integrado, los descendientes y la retención de salida.

## Decisiones de diseño pendientes de implementación

- **Negociación de presupuesto**. Verificar versión, oferta autenticada,
  capacidad y autoridad antes de elegir el contrato efectivo. Vincular
  esa elección a la identidad antes del despacho y cotejar el recibo.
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
- **Resultado y motivo (R6/R7)**. A partir del código legado opcional integrado,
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

### Secuencias de comandos propuestas

El [contrato de secuencias de node_exec](node-exec-sequences.md) propone una
recepción padre con un hijo durable y un presupuesto independiente por comando.
La forma escalar sigue disponible y el alcance de implementación está pendiente.
