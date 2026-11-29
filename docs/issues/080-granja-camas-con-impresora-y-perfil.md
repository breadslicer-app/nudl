---
title: "Granja: cada cama con su impresora y su perfil (solo escritorio)"
milestone: M6 · La app a la par de Bambu Studio
labels: [app, placas, granja, idea]
depends: [#74, #76, #28]
---
## La idea
Para quien tiene una granja de impresoras: en un solo proyecto, cada cama tiene asignada **una impresora concreta**
(no un modelo: dos A1 son dos impresoras distintas) con su perfil (impresora, proceso, filamentos). Las camas de
una misma impresora se ven agrupadas en la vista 3D con un contorno (un polígono que las encierra) y el nombre de la
impresora. Por ejemplo, 16 camas en 4×4: las 4 primeras rodeadas por "A1 #1", otras dos por "A1 mini", el resto por
"P1S".

- **Cortar todas** genera los archivos de todas las impresoras de una vez, cada cama con el perfil de su impresora.
- **Enviar** ya trae la impresora correcta elegida; "Enviar todo" manda cada cama a su impresora.
- Solo en el escritorio: en el celular sería demasiado. El celular abre igual esos proyectos (ver preguntas).

Bambu Studio no tiene esto: sus placas comparten una sola impresora y un solo perfil.

## Cómo encaja con lo que ya hay
- **Varias camas:** ya existen (layout, pertenencia, caché por cama, exportar y enviar una cama). La clave de caché ya
  es por cama, así que sumarle el perfil a la clave alcanza para cortar cada cama con el suyo.
- **#74 (ajustes por cama):** el modelo de datos por cama ya quedó preparado. Esto es su extensión natural: el
  "grupo" es un conjunto de ajustes por cama compartido por varias camas.
- **#76 (pestaña Dispositivo, AMS):** la lista de impresoras de la red y el mapeo AMS por impresora.
- **#28 (cola de impresión):** una impresora con varias camas necesita cola: imprime la primera y las demás esperan
  (o las sube a la tarjeta y avisa).

## Propuesta (a discutir)
- Un **grupo** = una impresora física (su id de la lista de impresoras, nunca el código de acceso) + su perfil.
  Cada cama pertenece a un grupo; una cama sin grupo usa la impresora y el perfil activos, como hoy.
- **Layout:** cada grupo ocupa un bloque de camas contiguas con el tamaño de cama de *su* modelo (un A1 mini es más
  chico). El contorno se dibuja alrededor del bloque, con el nombre en una esquina, como las etiquetas de cama.
- **Mover un objeto** a una cama de otro grupo lo revalida contra esa cama (tamaño, altura, filamentos).
- **Acomodar en la granja:** además de "acomodar todas", repartir objetos entre las impresoras **equilibrando el
  tiempo**, para que todas terminen más o menos a la vez. Es lo que más valor le da a una granja.
- **Exportar:** un `.gcode.3mf` por impresora (con sus camas adentro, como Bambu) o uno por cama; nombre de archivo
  con el nombre de la impresora.
- **Proyecto:** el grupo de cada cama se guarda en el 3MF como metadato propio de nudl (Bambu lo ignora y abre las
  camas con su perfil único). Nada privado en el archivo: ni serie ni código, solo un id local y el nombre.

## Preguntas a decidir
1. ¿El perfil va solo por grupo, o una cama puede pisarle algo a su grupo (por ejemplo, otro filamento)?
2. ¿Se pueden mezclar marcas en un mismo proyecto (Bambu + Klipper)? El corte sí; el envío depende de cada una.
3. Si una impresora tiene más camas que las que puede imprimir sin intervención: ¿cola automática (#28), o solo
   subirlas y avisar?
4. ¿Qué hace el celular al abrir un proyecto de granja: lo muestra sin contornos, lo abre en solo lectura, o deja
   elegir un grupo?
5. ¿Los grupos se crean a mano ("agregar impresora a la granja") o salen de la lista de impresoras de la red?
6. ¿Cómo se ve una granja de impresoras con camas de tamaños distintos: filas por grupo o un único grid?

## Criterio de aceptación
Un proyecto con 3 grupos de impresoras de modelos distintos (una repetida) se corta de una vez con el perfil de cada
grupo (cada cama igual que cortada sola con ese perfil), se guarda y se vuelve a abrir con sus grupos, y "Enviar
todo" manda cada cama a su impresora (probado contra el envío de prueba, sin impresora real).
