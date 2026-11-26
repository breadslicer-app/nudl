---
title: "App: aplicar los modificadores de Bambu y guardarlos"
milestone: M1 · Paridad con Bambu Studio
labels: [app, modelo, paridad]
depends: []
---
## Contexto
El motor y el CLI ya aplican las piezas modificadoras, los volúmenes negativos y los volúmenes de forzar/bloquear
soporte de un 3MF de Bambu (`nudl_engine::slice_plate_volumes`, `Object::bed_volumes`). La app carga los objetos sin
esos volúmenes (ya no los imprime como sólidos), pero todavía no se los pasa al motor, no los muestra y al guardar
(Ctrl+S) se pierden.

## Qué hacer
En el hilo de laminado de la app, armar los `nudl_engine::Volumes` de cada objeto como `slice_multi` del CLI
(`engine_volumes` en `apps/cli/src/main.rs`) y llamar a `slice_plate_volumes`. Mostrar los modificadores (como
Bambu: translúcidos) y escribirlos en `save_project` con su `subtype` y sus ajustes.

## Criterio de aceptación
El proyecto del usuario con dos modificadores (`wall_loops` 4) da en la app el mismo G-code que `nudl slice`, y un
proyecto guardado y vuelto a abrir conserva los modificadores.
