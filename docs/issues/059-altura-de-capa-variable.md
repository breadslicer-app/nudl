---
title: "Altura de capa variable: pintar el perfil con el mouse"
milestone: M1 · Paridad con Bambu Studio
labels: [app, paridad]
depends: []
---
## Bambu
`libslic3r/Slicing.cpp`: `layer_height_profile_adaptive`, `smooth_height_profile`, `adjust_layer_height_profile`,
`generate_object_layers`; el perfil se guarda por objeto en `Metadata/layer_heights_profile.txt`
(`Format/bbs_3mf.cpp`). En la app: `GLCanvas3D::LayersEditing` (adaptativo con calidad, suavizar, pintar con el
mouse).

## Hecho
- Motor: `nudl_engine::layer_profile` porta 1:1 `layer_height_profile_from_ranges`, `layer_height_profile_adaptive`
  (+ `SlicingAdaptive::prepare`/`next_layer_height`), `smooth_height_profile`, `adjust_layer_height_profile`,
  `PrintObject::update_layer_height_profile`, `generate_object_layers` y `check_object_layers_fixed`. Los rangos de
  capa (#60) pasan por el mismo `generate_object_layers` (antes interpolaba con otra fórmula que `lerp`).
- 3MF: `Metadata/layer_heights_profile.txt` se lee (`Object::layer_height_profile`, mismas reglas que el lector de
  Bambu) y se escribe al guardar (`object_id=N|` con `%f`, por índice de objeto). Un objeto con perfil se corta
  aparte (`plate_job.rs`, `ObjectGroup::layer_profile`); también cuenta para el rechazo de soportes orgánicos y para
  la torre de purga: el chequeo de Bambu (`Print::validate`), las capas que da `generate_object_layers` a cada
  objeto contra las del más alto, hasta donde llega el más bajo. Con varios filamentos el perfil se toma con la
  altura del objeto entero, no la de la parte de cada filamento. Los archivos por objeto
  (`layer_heights_profile.txt`, `layer_config_ranges.xml`) se numeran como Bambu: por ítem de `<build>`, no por
  recurso `<object>` (un modificador en un objeto anterior corría los números).
- `; Z_HEIGHT:` se escribe con `%g` como Bambu (`GCode::change_layer`): con capa variable dos capas pueden quedar a
  menos de 0.001 mm y con 3 decimales `nudl check` las veía como la misma Z. Cambia solo ese comentario en los
  árboles hybrid/slim/strong (capas de soporte propias), que ahora dicen lo mismo que el oráculo de Bambu.
- App (escritorio y celular): tarjeta "Variable layer height" del objeto seleccionado: Adaptive (calidad 0..1, 0.5
  de entrada), Smooth (radio 1..10, 5 de entrada, "Keep min"), Reset y el perfil dibujado (altura de capa vs Z). Cada
  cambio es un paso de deshacer y vuelve a cortar la placa (la clave de corte incluye el perfil). Prueba:
  `nudl-gui --screenshot <dir> --only layers --open <3mf>` (`--phone`, `--lang es`).
- Prueba contra Bambu: `adaptive`, `smooth` y `adjust` dan exactamente los mismos números (bit a bit) que el código de
  Bambu compilado tal cual (Benchy y una esfera, varias calidades, radios y "keep min"); un 3MF con Benchy (adaptativo
  0.5 + suavizado 5) y una esfera (adaptativo 0.1 + suavizado 1 con "keep min") cortado por el CLI de Bambu y por
  nudl: 350/350 y 141/141 Z de capa iguales; el mismo proyecto guardado por nudl y cortado por Bambu: iguales.

## Desviaciones
- `first_object_layer_height_fixed` es siempre verdadero: nudl no imprime balsa (`raft_layers` es una fila de
  `unsupported`).
- `adjust_layer_height_profile`: donde Bambu restaría 2 a un índice 0 (un `size_t` que da la vuelta; su `assert` lo
  descarta) nudl se queda en 0. No se llega con un perfil válido.

## Falta
- Pintar el perfil con el mouse (`LayersEditing`: clic izquierdo/derecho suma/quita, Shift vuelve a la base,
  Shift+derecho suaviza, la rueda cambia el ancho de banda; la textura de alturas sobre el objeto). El trazo ya está
  portado y probado (`adjust_layer_height_profile`); falta la interacción en la vista 3D y en el celular.
- `.bread` no tiene dónde guardar el perfil (el `PROG` de nudl lleva ajustes y rangos, no el perfil): al guardar un
  `.bread` el perfil se pierde. No se extendió el formato.
- La tarjeta se queda con el texto del objeto anterior cuando no puede calcular el del seleccionado
  (`refresh_layer_profile`: `layer_profile_of` da `None` y solo se vacía el dibujo).
- El perfil no se lee de un 3MF sin `Metadata/model_settings.config` (`read_3mf_settings` sale antes); Bambu lo lee
  igual.
- En el celular "Este objeto" sigue diciendo "Se imprime con los ajustes de la placa" cuando el objeto tiene perfil
  variable.
- Guardar en `.bread` pierde el perfil sin avisar al usuario (debería decirlo, como lo que se descarta al abrir).
- `adaptive_layer_height=1` (procesos de otras marcas) sigue usando `layers::plan_adaptive`, una versión propia del
  mismo algoritmo; podría pasar a ser `layer_height_profile_adaptive` + `generate_object_layers` (cambia la salida de
  esos procesos: comprobar con sus oráculos).
