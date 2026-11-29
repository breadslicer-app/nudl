---
title: "Ajustes por objeto que no son de región (altura de capa, soporte, borde...)"
milestone: M1 · Paridad con Bambu Studio
labels: [motor, modelo, paridad]
depends: []
---
## Bambu
Cada `PrintObject` tiene su `PrintObjectConfig` (`PrintApply.cpp` `Print::apply`): altura de capa y de la primera
capa, soporte y sus parámetros, borde, balsa, generador de paredes, fuzzy, costura, etc. por objeto, y los rangos de
altura (`layer_config_ranges.xml`) pueden cambiar la altura de capa.

## nudl hoy
Solo se aplican las claves de región (`nudl_profile::REGION_KEYS`); las demás se cuentan y se avisan sin aplicar
(`nudl_model::volumes::object_only_settings`). El motor corta el plato con un solo `PrintConfig`.

## Criterio de aceptación
Oráculos de un 3MF con dos objetos de altura de capa distinta, uno con soporte y otro sin, y uno con borde propio:
capas por objeto iguales a Bambu, gramos ±1 %; sin ajustes por objeto, byte-idéntico.
