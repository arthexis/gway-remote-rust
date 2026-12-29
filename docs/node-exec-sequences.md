# Secuencias de comandos en node_exec

Propuesta para revisión de alcance.

## Solicitud y compatibilidad

`node_exec` conserva `command` escalar con su semántica actual. La nueva
forma optativa `commands` acepta una lista ordenada de comandos
independientes, inicialmente con `argv` tipado por elemento. Las dos formas
son mutuamente excluyentes. Un cliente usa `commands` solo tras negociar la
capacidad correspondiente. La lista nunca se concatena como texto shell.

`cwd`, `envs`, `become` y la selección de perfil se aplican a todos los hijos
en la primera versión. Cada hijo inicia un proceso nuevo con ese contexto.
Los cambios al entorno o al directorio dentro de un proceso no pasan al
siguiente. Los efectos externos, como cambios de archivos, conservan la
semántica del sistema operativo. Pipelines, redirecciones, bloques y bucles
siguen disponibles mediante la forma escalar shell. Los overrides de
`cwd` y `envs` por paso quedan sujetos a evidencia de uso y a un contrato
de herencia explícito. `become` permanece común.

## Recepción y almacenamiento

La autorización existente se aplica una vez a la recepción padre. El mismo
commit de base de datos reserva el padre y todos los hijos, después de
validar su número y los presupuestos, y de comprobar capacidad para
completar los recibos. Un rechazo deja la recepción sin hijos despachables.

- El padre conserva el ID, propietario, nodo, digest versionado del contexto
  y de la lista ordenada, política de fallo, estado de recepción y marcas
  de tiempo. El estado agregado distingue éxito, fallo de comando, cancelación,
  expiración, vencimiento e incertidumbre.
- Cada hijo tiene una clave estable `(parent_id, ordinal)`, con ordinal
  desde cero. Su registro conserva la referencia al comando privado,
  perfil y límites resueltos, estado, marcas de claim, inicio y término,
  identidad comprobada del proceso o grupo, motivo terminal y código
  observado cuando exista. Los timestamps no sustituyen una observación
  de inicio o de salida.
- La salida privada queda asociada al hijo, con límites explícitos, cursores
  estables, caducidad y control de propietario derivados del padre. El
  recibo muestra el orden, el estado y la disponibilidad de salida. Los
  argumentos, entorno y salida cruda quedan fuera de vistas y logs ordinarios.
  Un recibo expirado nunca vuelve a exponer salida.
- Un reintento del mismo propietario y nodo con el mismo ID y digest devuelve
  el mismo padre y sus hijos en el mismo orden. Cambiar la lista, su orden o su
  contexto con el mismo ID genera conflicto. La autorización de la recepción
  no convierte un reintento en un nuevo despacho.

## Orden, fallo y recuperación

El escritor durable reclama solo el siguiente hijo elegible. Puede haber
como máximo un hijo activo por padre. El broker persiste identidad antes
de liberar el proceso y confirma el resultado del hijo y la liberación de
su contención antes de permitir el siguiente claim. El código de salida
observado y la razón del estado se guardan por separado.

La política inicial equivale a una cadena `&&` plana de comandos
independientes. Un hijo habilita al siguiente únicamente con éxito
confirmado y salida cero. El primer fallo, fallo de arranque, vencimiento
o resultado incierto detiene el avance y marca los hijos pendientes como
`not_started` con la causa. El padre refleja el resultado que detuvo el
avance y señala el ordinal. Los estados y efectos previos se conservan.
Una variante de continuar tras fallo requiere una política posterior.

Cancelar el padre cierra la admisión del siguiente hijo de forma durable.
Si existe un proceso activo, el supervisor solicita la cancelación de su
grupo por identidad comprobada. Los hijos pendientes quedan `not_started`
con motivo de cancelación. Los hijos ya terminales conservan su resultado.
El escritor serializa la cancelación, el avance y el cierre del padre.
Si el orden real de los eventos no se puede acreditar, se conserva la
incertidumbre en lugar de inferir cancelación, fallo o éxito.

Después de un reinicio solo se avanza ante evidencia durable de que los
hijos previos terminaron con éxito, el siguiente nunca se reclamó y la
recepción sigue habilitada. Un claim cuya ejecución no se puede descartar
se reconcilia mediante su autoridad y supervisor originales. No se
relanza. Si falta identidad o resultado verificable, el padre detiene los
pasos restantes y los recibos conservan la evidencia disponible.

## Presupuesto por hijo y admisión de la lista

El reloj de ejecución de cada hijo empieza en su lanzamiento. El worker
aplica sus propios límites de tiempo, memoria, tareas y salida bajo
contención. Tres hijos con 60 s tienen 60 s cada uno, con 180 s como suma
de máximos de ejecución. En cualquier momento el costo de ejecución
activo es el del hijo en curso. El perfil común se resuelve y persiste
para cada hijo antes de admitir la lista.

Para la primera versión se propone un máximo de **8 hijos** y una suma de
presupuestos de ejecución de **900 s** por recepción en modo arreglo. Si
la suma excede el límite, se rechaza la lista al admitirla. La espera
previa al primer lanzamiento y las transiciones entre hijos tienen
límites operativos separados, con margen explícito para arranque y
limpieza. Si la transición o la cola pierde su ventana, se cierran los
hijos aún sin iniciar. Los 900 s son un límite de admisión, no un
temporizador que recorta un hijo activo. La cancelación y las expiraciones
independientes del perfil mantienen sus reglas explícitas.

Contabilizar la suma de presupuestos para la cuota de cola del propietario
y del nodo, además de acotar bytes de entrada, reserva de recibos y salida.
La concurrencia y el margen efectivo se comprueban por hijo al despachar.
La elección de 8 y 900 requiere calibración con el uso medido. El comando
escalar conserva sus límites vigentes.

## Medición y pruebas de alcance

Clasificar un snapshot autorizado con un parser del dialecto, exportando
solo agregados. Una secuencia candidata tiene dos o más operaciones
sustantivas ordenadas después de excluir la preparación equivalente a
`cwd`, `envs` y `become`. Separar cadenas `&&`, listas de continuación,
pipelines, redirecciones, bloques, bucles y casos sin clasificación.
Publicar el denominador y las intersecciones por solicitud, sin convertir
frecuencias de prefijos o herramientas en frecuencia de secuencias.

Antes de habilitar la capacidad, verificar compatibilidad escalar, tres
plazos independientes, cancelación en el límite entre hijos, resultado
perdido, reinicio, rechazo por capacidad, coincidencia de digest y
retención privada por ordinal. El alcance de implementación queda
pendiente de decisión.
