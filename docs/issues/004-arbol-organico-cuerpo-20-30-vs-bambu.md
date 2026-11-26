---
title: Árbol orgánico: cuerpo +20–30% vs Bambu
milestone: M1 · Paridad con Bambu Studio
labels: [soportes, paridad]
depends: []
---
## Contexto
En todos los casos (con y sin pintado) el cuerpo del árbol orgánico es +20–30% más que el de Bambu.
La capa superior de soporte de Bambu tiene 3–5× menos puntas, ya fusionadas (repisa: 39 vs ~180).
El suavizado orgánico es port línea por línea y no es la causa.

## Qué hacer
Comparar el muestreo de puntas y el primer paso de propagación (`TreeSupport3D.cpp`) con `support/tree.rs`.

## Criterio de aceptación
Cuerpo dentro de ±5% de Bambu en repisa, arco y hongo; md5 de los casos sin soporte sin cambios.
