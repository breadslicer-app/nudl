---
title: Cola de impresión con limpieza automática
milestone: M4 · Limpieza de cama y cola de impresión
labels: [limpieza, puente]
depends: [#27]
---
## Idea
En el daemon: imprimir → esperar a que la cama se enfríe al umbral → limpiar (#27) → siguiente trabajo.
Con tope de trabajos seguidos y pausa ante cualquier error HMS o si la limpieza no terminó bien.
