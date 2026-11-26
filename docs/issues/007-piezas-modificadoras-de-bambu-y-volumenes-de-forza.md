---
title: Piezas modificadoras de Bambu y volúmenes de forzar/bloquear soporte
milestone: M1 · Paridad con Bambu Studio
labels: [modelo, paridad]
depends: []
---
## Contexto
Un proyecto real del usuario tiene dos piezas modificadoras: nudl no aplica sus ajustes y parece tratarlas
como sólidas (diferencias de paredes y relleno). Tampoco lee los volúmenes de forzar/bloquear soporte
(solo el pintado).

## Qué hacer
Leer los volúmenes por tipo (`ModelVolumeType`) del 3MF de Bambu, aplicar los ajustes por rango de
volumen como `PrintObject` y no imprimir los modificadores como pieza.

## Criterio de aceptación
Oráculo de Bambu con un modificador de relleno y otro de paredes; nudl dentro de lo habitual.
