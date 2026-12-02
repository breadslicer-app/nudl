---
title: "Árbol orgánico: cuerpo +20–40% vs Bambu, apoyo en la pieza y soporte sobre nada"
milestone: M1 · Paridad con Bambu Studio
labels: [soportes, paridad]
depends: []
---
## Contexto
En todos los casos (con y sin pintado) el cuerpo del árbol orgánico es más que el de Bambu: +20–30% en repisa, arco
y hongo, +31% en Benchy con soporte, +20–40% en las placas con ramas que bajan a la pieza (abajo).
La capa superior de soporte de Bambu tiene 3–5× menos puntas, ya fusionadas (repisa: 39 vs ~180).
El suavizado orgánico es port línea por línea y no es la causa.

Hecho: las puntas sobre la pieza (no sobre la cama) no bajaban. Su primer paso es "sin moverse" y nudl simplificaba
su área (un círculo de 0,01 mm) en 0,025 mm: quedaba una astilla de la que nada crecía y la rama colgaba de su punta,
con las capas densas de debajo del techo sobre el aire (Z 19,2 en las placas `inter` de #60). Bambu no simplifica
ahí; ahora bajan hasta la pieza como en Bambu y una rama que no puede bajar pierde su punto, como en Bambu
(`result_on_layer_reset`), en lugar de quedar colgada. `drop_floating` saca también techos y pisos sin nada debajo.
Por eso esas placas suman soporte: `inter` 11,36 → 11,65 g (Bambu 10,80), una cavidad en C (piso 30×20×2 mm, techo a
10–12 mm) 4,22 → 4,48 g (Bambu 4,07), Benchy con soporte 12,66 → 12,76 g (Bambu 12,52).

## Qué hacer
- Comparar el muestreo de puntas y el primer paso de propagación (`TreeSupport3D.cpp`) con `support/tree.rs`.
- Apoyo en la pieza: Bambu busca hacia arriba la capa más alta en que la rama toca una superficie apoyable
  (`set_to_model_contact_to_model_gracious`); nudl la apoya donde la pieza queda debajo, una capa más abajo, y el piso
  de interfaz sale en la capa del hueco Z inferior, pegado a la pieza (cavidad: 233 mm de piso a Z 12,2 sobre el
  piso de la pieza en Z 12,0; Bambu empieza en 12,4, sin piso de interfaz).
- Soporte sobre nada que queda (`nudl check`, `support-floating`; 28 avisos en el conjunto de regresión antes, 17
  después):
  - orgánico: un agujero que se abre entre troncos fusionados (cada isla se imprime como una sola pared, hueca)
    pone su pared sobre el interior vacío de la capa de abajo (Benchy con soporte, Z 33,4, 7,9 mm; `inter-gap` de
    #60, Z 1,04). Bambu dibuja igual (`tree_supports_generate_paths`); en Benchy no le pasa por tener menos puntas.
  - hybrid y slim: los mismos avisos, en las mismas capas, que los oráculos de Bambu (hongo slim capa 144, cavidades).
  - strong: casi igual a Bambu capa por capa; la interfaz densa sobre la base rala pasa el umbral de 5 mm en nudl y
    no en Bambu.
  - normal (no es del árbol): nudl pone una capa de base rala sobre la pieza y la interfaz inferior, más ancha,
    encima; Bambu imprime primero la interfaz inferior, en capas propias (`SupportMaterial.cpp`).

## Criterio de aceptación
Cuerpo dentro de ±5% de Bambu en repisa, arco y hongo; md5 de los casos sin soporte sin cambios; ningún
`support-floating` donde el oráculo de Bambu no lo tiene.
