---
title: ".bread: lo que falta al guardar (volúmenes negativos, soportes de Breadslicer al mover, pintura en ahuecados)"
milestone: M6 · La app a la par de Bambu Studio
labels: [app, modelo]
depends: [71]
---
## El formato
`.bread` es el formato de Breadslicer (crate `bread-format` 0.6, SPEC v3, congelada en el tag `spec-v3` de
`breadslicer-app/bread-format`). Varios programas comparten un archivo (SPEC §7.4): la escena, las mallas que
muestran las hojas, los metadatos, los roles y la miniatura son de todos; `PROJ`, `SUPP`, `HOLW` y `SPRV` son de
Breadslicer; cada entrada de `PROG`, `SURF` y `VOLM` es del programa que nombra. El de nudl se llama `nudl`.

## nudl hoy
- **Abre** (`crates/model/src/bread.rs`): un objeto por hoja de modelo; su pintura de soportes (`SURF` de `nudl`
  tipo 3, y los tipos 1 y 2 de un `SURF` versión 1 sin dueño), sus volúmenes (`VOLM` de `nudl`: forzadores,
  bloqueadores y modificadores), sus filamentos, ajustes, rangos de capas, lugares y placas (`PROG` de `nudl`,
  JSON, `bread_doc.rs`). La pintura y los volúmenes de otros programas quedan en el archivo y se avisa que no se
  usan (la de Breadslicer es para resina). Un volumen negativo ya viene recortado en la malla de la hoja: se
  imprime esa y el volumen queda como está.
- **Guarda** (`bread_save.rs`, `bread_splice.rs`): un proyecto que vino de un `.bread` se guarda adentro (Guardar,
  sin diálogo en el escritorio; el celular comparte una copia); "Guardar como…" ofrece `.bread` junto a 3MF; un
  proyecto de otro lado se guarda como `.bread` nuevo con solo lo de nudl. Mover, girar, escalar y reflejar cambian
  la transformación de la hoja; borrar saca el nodo, las entradas sobre él y renumera; agregar y copiar crea hojas
  nuevas. Cada trozo que no cambió se copia con los mismos bytes, y antes de escribir se relee y se pasa
  `check_edit_remapped` como `nudl`: si falla, no se escribe nada. Si el archivo cambió en el disco desde que se
  abrió, Guardar no lo pisa.
- Pruebas: `cargo test -p nudl-model bread` y `--test bread_conformance` (los archivos de conformidad de
  `bread-format` en `crates/model/tests/data/bread-conformance`); en la app, `--screenshot <dir> --only plates`
  guarda las placas como `.bread`, mueve un objeto, guarda adentro y relee (líneas `plates: .bread`).

## Qué falta
- **Volúmenes negativos:** la SPEC pide que la hoja muestre el modelo ya recortado (con una entrada tipo 5, el
  modelo sin recortar). nudl no tiene booleanas de mallas (#71): un objeto con volúmenes negativos no se guarda
  como `.bread` (error que lo dice); los que ya traía el archivo quedan como estaban.
- **Soportes de Breadslicer al mover un modelo:** Breadslicer dibuja los soportes en una hoja raíz propia, en el
  espacio del mundo, y los marca viejos cuando el modelo cambia de lugar. nudl mueve solo la hoja del modelo (la
  escena es de todos) y deja la de soportes donde estaba. Pregunta abierta para BREADFORMAT: ¿un programa que mueve
  un modelo con entrada `SUPP` debe mover también la hoja de soportes (y su `SPRV`), o dejarla para que Breadslicer
  los regenere?
- **Pintura en modelos ahuecados:** nudl pinta el original macizo; `SURF` pinta la hoja, que muestra el hueco. Se
  avisa y no se guarda. Haría falta pintar sobre el hueco, o que la SPEC permita pintura sobre el original de
  `HOLW`.
- **Copias por referencia (subárboles):** cada copia se mueve en el marco del nodo compartido; si las copias no
  coinciden ahí, cada una se mueve en su propia referencia. Mover una sola pieza de un grupo referenciado no tiene
  nodo propio donde escribirse (error que lo dice); las copias comparten pintura, volúmenes y ajustes (aviso).
- **Trozos de borrador de Breadslicer** (`SUPP`/`HOLW` versión 1): se guardan tal cual; un guardado que renumeraría
  nodos (borrar objetos) se rechaza, porque nudl no puede renumerarlos ni puede tirarlos. Pregunta para
  BREADFORMAT: ¿la SPEC debería dejar que otro programa los quite al renumerar, como a los trozos desconocidos?
- **Límites al abrir:** 32 referencias anidadas, 256 nodos de profundidad, 20 000 hojas mostradas y un millón de
  nodos visitados por archivo; 2 000 000 de triángulos de volúmenes (`VOLM`) en total.
- **Mallas reconstruidas al abrir** (una reparación que cambió las caras): su pintura y sus filamentos por cara no
  se pueden escribir sobre la malla de la hoja (aviso). Escribir la malla reparada en la hoja (cambio permitido:
  la malla es de todos) dejaría vieja la pintura de los otros programas.

## Criterio de aceptación
Un proyecto con volúmenes negativos se guarda como `.bread` y Breadslicer lo abre recortado; mover un modelo con
soportes de Breadslicer hace lo que BREADFORMAT decida.
