---
title: "Impresoras que todavía no pasan la paridad con Bambu Studio"
milestone: M1 · Paridad con Bambu Studio
labels: [impresora, paridad]
depends: []
---
## Contexto
nudl trae los perfiles de las 12 marcas que instala Bambu Studio (202 máquinas con un extrusor o dos) y ofrece solo las
que pasan `scripts/parity_all_machines.py`: cada máquina con su proceso y filamento por defecto, Benchy y el estante con
soporte en árbol, contra la CLI de Bambu (capas, inicio y fin del G-code, gramos ±1 % en Benchy, tiempo ±5 %, material
por capa). Hoy pasan 50 (`profiles/offered.txt`): 19 de Bambu Lab (A1 y A1 mini 0.4/0.6; P1P, P1S, X1, X1 Carbon y X1E
0.2/0.4/0.6) y 31 de Anycubic, Creality, Elegoo, Geeetech y Qidi. La tabla completa queda en `.local/parity/all/`.

## Lo que falla, por causa
- **Tiempo en Benchy (39)**: las boquillas 0.2 del A1 y el A1 mini (+6.8 % / +7.5 %: su estimador está fijo, ver
  abajo), las 0.8 de P1/X1 (+5.5 %), el H2S (+8 a +36 %), Ender-3 S1/Ender-5/Ender-6/CR-10 V2 (−16 %: algunas líneas
  de relleno sólido salen de 0.62 mm donde Bambu pone 0.45, a la misma velocidad), Prusa MK3S/MINI (−5.3 a −5.9 %),
  Qidi X-*3 (Klipper), Voxelab y varias Geeetech 0.2/0.6.
- **Tiempo con soporte (26)**: Voron, Qidi Q1/X-*, Elegoo Neptune 3, CR-6 0.6/0.8, Chiron, i3 Mega S, Troodon
  Klipper. Los árboles de nudl ponen ~5–7 % más material y ~35 % más retracciones que los de Bambu (también en el A1);
  en una impresora lenta con retracción Bowden larga eso pasa del 5 % aun descontando el material.
- **Gramos en Benchy (11)**: Geeetech A10/A20/Mizar 0.4: +1.2 %.
- **Capas con soporte (7)**: A1/A1 mini 0.8 (una capa de menos: la cuenta de Bambu suma `print_z` en coma flotante;
  nudl ya la copia salvo en el A1, que está fijo), Neptune 4 y Kobra Plus (su proceso pide `adaptive_layer_height`:
  Bambu elige ahí el árbol híbrido con capas de soporte propias, 175 contra 115).
- **Otros (9)**: Ender-3 V3/K1 0.6, A30, Qidi X-Plus/X-CF Pro: material por capa en el soporte o tiempo justo afuera.
- **Plantillas de boquillas nuevas (8)**: A2L y P2S usan variables del grupo de boquillas de Bambu
  (`initial_filament_id`, `nozzle_diameter_at_nozzle_id`) que nudl no tiene.
- **Sin oráculo (18)**: Bambu Studio rechaza sus propios perfiles 0.8 de K1, Geeetech y Qidi ("incorrect slicing
  parameters") y el Troodon RRF (Bambu 02.07 solo acepta `marlin` y `klipper`).
- **Perfiles rotos (5)**: Anker M5/M5C usan E absoluta y su `layer_change_gcode` hace `G92 E0`: la salida de Bambu
  extruye ~70 mm de golpe en cada capa (nudl escribe E relativa y no lo hace, pero no se puede comparar); 4Max Pro y
  Tronxy dicen `marlin` pero arrancan con una macro de Klipper (`PRINT_START`), que Marlin ignora: imprimirían frías;
  Kobra 2 tampoco pasa el chequeo.
- **Sin proceso que les sirva (12)**: Neptune 4 0.2/0.6/0.8: ningún proceso de Elegoo los nombra.
- **Dos extrusores (17)**: H2D, H2D Pro, H2C, X2D y Neptune 2D: nudl corta para un extrusor.

## Qué hacer
- Decidir si el A1 y el A1 mini dejan de estar fijos (`nudl_profile::pinned_output`): con el planificador de Bambu el
  Benchy del A1 da +0.8 % en vez de +4.2 % y la 0.2 +3.3 % en vez de +6.8 %, y la cuenta de capas sería la de Bambu;
  cambia su salida (solo los `M73` y el tiempo, y una capa más en alturas justas), por eso no se tocó.
- Retracciones de los árboles (el mismo trabajo que #4) y las líneas de 0.62 mm del relleno sólido.
- El sobrecosto de tiempo de los z-hop con "Auto Lift" (P1S: el estimador de nudl sobre el G-code de Bambu da +6 % con
  saltos y +1.3 % sin ellos).
- Las variables de boquilla del A2L/P2S y el soporte normal de Bambu con capas propias
  (`independent_support_layer_height`, `SupportMaterial.cpp`; el soporte normal de nudl no las tiene en ninguna
  impresora).
- Volver a correr `python -I scripts/parity_all_machines.py` después de cada arreglo: reescribe `profiles/offered.txt`.

## Notas
- En las impresoras de otras marcas nudl imprime un solo filamento: el cambio de filamento (AMS, color por altura) es
  la lógica del A1 y no se midió en otras (la app oculta "Agregar filamento"; la CLI lo rechaza).
- "Llenar la cama" en una impresora con falda (`skirt_loops`, muchas de otras marcas) deja la falda fuera de la cama
  junto al borde, como en Bambu, que deja ese margen solo para la falda por objeto (`get_real_skirt_dist`; nudl no lo
  deja ni ahí). El chequeo de nudl lo frena ("NO imprimir").
