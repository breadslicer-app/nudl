---
title: "Árbol orgánico: lo que queda vs Bambu (Benchy +17%, connect_base_support, soporte sobre nada)"
milestone: M1 · Paridad con Bambu Studio
labels: [soportes, paridad]
depends: []
---
## Contexto
El cuerpo del árbol orgánico era +13–41% el de Bambu: nudl ponía 2 a 2,5 veces las puntas (repisa 196, ahora 92).

Hecho:
- Puntas como Bambu: las líneas de `generate_support_infill_lines` (el relleno de soporte, en zig-zag) y
  `ensure_maximum_distance_polyline` portado tal cual (cada punto a `connect_length`, 1,78 mm, de todos los ya
  tomados en esa polilínea, no filas a 0,92 mm). Cuerpo vs Bambu: repisa +24,7% → −0,4%, arco +23,4% → −1,9%,
  hongo +13,0% → −2,9%, Benchy +32,2% → +16,8%; gramos de los oráculos orgánicos dentro de ±1% (inter −3,7%).
- Las puntas sobre la pieza bajan hasta ella (antes colgaban de su punta, Z 19,2 en las placas `inter` de #60); una
  rama que no puede bajar pierde su punto y su apoyo "gracious" (`result_on_layer_reset`).
- Hueco Z inferior: el piso se corta con la colisión como en Bambu (antes se imprimía en la capa del hueco, pegado a la
  pieza: 84% del soporte apoyado sobre la pieza a 0 mm en las cavidades; ahora ≥ 0,2 mm, como Bambu);
  `drop_floating` mira la pieza debajo de todo el hueco; `set_to_model_contact_to_model_gracious` portado.
- Agujeros y separaciones que se abren dentro de una isla de ramas fundidas (hueca: solo se imprimen sus paredes,
  como en Bambu) se llevan hacia abajo hasta donde apoyan (Benchy con soporte, Z 33,4: un anillo a 2,5–4,65 mm de
  todo, ahora sin aviso).
- `drop_floating` saca también techos y pisos sin nada debajo.

## Qué hacer
- `connect_base_support` (#6): las líneas de las puntas se unen con el zig-zag de FillRectilinear, como la base del
  hybrid; Bambu las une con `FillSupportBase`. Con eso portado, revisar Benchy (+16,8%) y la cavidad chica (+12,1%).
- Soporte sobre nada que queda (`nudl check`, `support-floating`; 28 avisos en el conjunto de regresión al empezar,
  14 ahora, en 114 salidas):
  - hybrid y slim: los mismos avisos, en las mismas capas, que los oráculos de Bambu.
  - strong: casi igual a Bambu capa por capa; la interfaz densa sobre la base rala pasa el umbral de 5 mm en nudl y
    no en Bambu.
  - normal (no es del árbol): una capa de base rala sobre la pieza y la interfaz inferior, más ancha, encima; Bambu
    imprime primero la interfaz inferior, en capas propias (`SupportMaterial.cpp`).
  - orgánico, `inter-gap` de #60 (Z 19,64, 6,9 mm): el primer techo hace puente hasta 3,2 mm más allá de la última
    rama junto a la columna del gancho de arriba; Bambu se niega a cortar esa placa (choque de G-code).

## Criterio de aceptación
Cuerpo dentro de ±5% de Bambu en repisa, arco y hongo (cumplido); Benchy dentro de ±5%; md5 de los casos sin soporte
sin cambios; ningún `support-floating` donde el oráculo de Bambu no lo tiene.
