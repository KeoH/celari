# Documento de Requisitos del Producto (PRD)
**Nombre del proyecto:** Celari  
**Versión del documento:** 1.2  
**Plataformas objetivo:** Windows, macOS y Linux (Escritorio nativo)  
**Tecnología base:** Rust  

---

## 1. Visión y Propósito del Producto

**Celari** es una aplicación de animación 2D vectorial de escritorio inspirada en el flujo de trabajo clásico de Macromedia/Adobe Flash (época Flash MX / Flash 8), diseñada específicamente para crear capítulos de dibujos animados, cortos independientes y animaciones web de forma ágil, expresiva y ligera.

El software moderno de animación suele dividirse entre herramientas excesivamente complejas orientadas a estudios AAA o herramientas simples que carecen de funciones esenciales como símbolos reutilizables y sincronización precisa de audio. El propósito de **Celari** es recuperar la **inmediatez creativa del editor clásico de Flash** —donde una sola persona podía dibujar, animar, sincronizar voces y publicar un episodio completo o entregar sus planos listos para montaje externo— aprovechando el rendimiento nativo, la seguridad de memoria y la portabilidad de **Rust**.

### 1.1 Público Objetivo
* **Animadores 2D independientes y creadores de contenido:** Personas que producen series animadas para YouTube, redes sociales o web.
* **Ilustradores y nostálgicos del flujo Flash:** Artistas acostumbrados al dibujo vectorial rápido, el *onion skinning* y la animación híbrida (cuadro a cuadro + interpolación).
* **Estudios pequeños y educadores:** Equipos que buscan una alternativa nativa, rápida, multiplataforma, sin suscripciones pesadas y fácil de integrar en un flujo de postproducción externo (DaVinci Resolve, Premiere, After Effects, Blender, Kdenlive).

---

## 2. Pilares de la Experiencia "Estilo Flash"

Para capturar la esencia del editor clásico y evitar que sea simplemente un editor de video o de SVG genérico, el producto debe respetar cinco pilares fundamentales:

1. **Dibujo vectorial intuitivo y "orgánico":** Herramientas de trazo y relleno que permiten dibujar como en papel, incluyendo la capacidad de **fusión de formas (*Merge Drawing*)** donde los trazos dividen rellenos y las áreas cerradas se pintan instantáneamente con el bote de pintura.
2. **Línea de tiempo basada en fotogramas (*Frame-by-Frame Timeline*):** Rejilla discreta de fotogramas por segundo (ej. 12, 24 o 30 FPS) con distinción visual clara entre *Keyframe* (fotograma clave con contenido), *Blank Keyframe* (clave vacío) y *Frame* extendido.
3. **Símbolos y Biblioteca reutilizable:** Capacidad de encapsular dibujos o animaciones completas dentro de "Símbolos" (Gráficos o *MovieClips* con su propia línea de tiempo interna) para reutilizar bocas (*lip-sync*), ojos, fondos o ciclos de caminata.
4. **Animación híbrida:** Combinación fluida de dibujo fotograma a fotograma (con papel cebolla / *Onion Skin*) e interpolaciones automáticas (*Classic Tween* y *Shape Tween*) con curvas de suavizado (*easing*).
5. **Sincronización real de audio en la línea de tiempo:** Visualización de ondas de sonido directamente en las capas, soporte para *audio scrubbing* (escuchar el audio al arrastrar el cabezal fotograma a fotograma para sincronizar labios) y exportación audiovisual sincronizada, tanto en video cerrado como en activos sin pérdida para montaje externo.

---

## 3. Alcance Funcional (Requisitos Funcionales)

### 3.1 Escenario (*Stage*) y Herramientas de Dibujo Vectorial
| ID | Requisito | Prioridad | Detalle |
| :--- | :--- | :--- | :--- |
| **RF-01** | Lienzo vectorial infinito con *Stage* | Alta (MVP) | Área de cámara definida (ej. 1920x1080, 1280x720) con zona exterior gris (*pasteboard*), zoom fluido, paneo y rotación del lienzo. |
| **RF-02** | Herramientas básicas de dibujo | Alta (MVP) | Lápiz (con suavizado automático de curvas Bézier), Pincel (trazo de grosor variable/sensibilidad de presión), Línea, Rectángulo, Óvalo y Pluma. |
| **RF-03** | Selección y edición directa de curvas | Alta (MVP) | Herramienta de selección (flecha negra) que permite arrastrar directamente el borde de una línea para curvarla sin manipular manejadores Bézier (rasgo icónico de Flash), más subselección (flecha blanca) para nodos exactos. |
| **RF-04** | Bote de pintura (*Paint Bucket*) y Cuentagotas | Alta (MVP) | Relleno vectorial de regiones cerradas con tolerancia configurable para cerrar pequeños huecos (*Close Small/Medium/Large Gaps*). |
| **RF-05** | Borrador vectorial | Alta (MVP) | Borrado en modo normal, solo rellenos o solo trazos. |
| **RF-06** | Modos *Object Drawing* y *Merge Drawing* | Media (v1.0) | El MVP inicia con *Object Drawing* (formas agrupadas independientes) y añade *Merge Drawing* (fusión planar automática en la misma capa). |
| **RF-07** | Transformación libre | Alta (MVP) | Escalar, rotar, sesgar (*skew*) y mover el punto de pivote (*anchor point*) de objetos y símbolos. |

### 3.2 Línea de Tiempo (*Timeline*) y Animación
| ID | Requisito | Prioridad | Detalle |
| :--- | :--- | :--- | :--- |
| **RF-08** | Gestión de capas | Alta (MVP) | Crear, eliminar, reordenar, ocultar, bloquear, modo contorno (*outline*), carpetas de capas y capas guía/máscara (v1.0). |
| **RF-09** | Operaciones de fotogramas | Alta (MVP) | Insertar Fotograma (`F5`), Insertar Fotograma Clave (`F6`), Insertar Clave Vacío (`F7`), borrar fotogramas, arrastrar y duplicar fotogramas. |
| **RF-10** | Papel cebolla (*Onion Skin*) | Alta (MVP) | Visualización semitransparente de fotogramas anteriores (tinte rojo/azul) y posteriores (tinte verde) con rango ajustable en la cabecera del *timeline*. |
| **RF-11** | Interpolación Clásica (*Motion/Classic Tween*) | Alta (MVP) | Interpolación de posición, rotación, escala, sesgado y opacidad/tinte de color entre dos fotogramas clave con curvas de *easing* (lineal, *ease-in/out*, Bézier personalizada). |
| **RF-12** | Interpolación de Forma (*Shape Tween*) | Baja (v1.1) | Morfología automática entre dos trazos vectoriales sin agrupar en fotogramas clave distintos. |
| **RF-13** | Escenas múltiples | Media (v1.0) | Organizar un capítulo largo en múltiples escenas secuenciales que se concatenan al exportar. |

### 3.3 Biblioteca y Símbolos
| ID | Requisito | Prioridad | Detalle |
| :--- | :--- | :--- | :--- |
| **RF-14** | Conversión a Símbolo (`F8`) | Alta (MVP) | Convertir selección en un Símbolo reutilizable almacenado en la Biblioteca del proyecto. |
| **RF-15** | Símbolo Gráfico con control de fotograma | Alta (MVP) | Permite instanciar un símbolo y elegir si se reproduce en bucle (*Loop*), una vez (*Play Once*) o en un fotograma específico (*Single Frame*, esencial para *lip-sync* de bocas y poses). |
| **RF-16** | Edición in-situ (*Edit in Place*) | Media (v1.0) | Doble clic sobre una instancia en el escenario para editar su línea de tiempo interna viendo el resto de la escena atenuada de fondo. |

### 3.4 Audio y Sincronización
| ID | Requisito | Prioridad | Detalle |
| :--- | :--- | :--- | :--- |
| **RF-17** | Importación de audio | Alta (MVP) | Soporte nativo para WAV, MP3, OGG y FLAC; gestión de clips en la Biblioteca. |
| **RF-18** | Capas de audio con forma de onda | Alta (MVP) | Dibujar la forma de onda (*waveform*) en la línea de tiempo, ajustar punto de inicio, recorte (*trim*), volumen y fundidos (*fade in/out*). |
| **RF-19** | Modos de sincronización (*Stream* vs *Event*) | Alta (MVP) | Modo **Stream**: bloqueado estrictamente al fotograma (permite *scrubbing* y sincronización labial). Modo **Event**: dispara un efecto de sonido (SFX) en un fotograma clave concreto. |
| **RF-20** | *Audio Scrubbing* | Alta (MVP) | Al mover manualmente el cabezal (*playhead*) por los fotogramas, reproducir el fragmento de audio correspondiente a cada fotograma. |

### 3.5 Exportación Multimedia y Gestión de Proyectos
| ID | Requisito | Prioridad | Detalle |
| :--- | :--- | :--- | :--- |
| **RF-21** | Exportación de Video con Audio | Alta (MVP) | Exportar a **MP4 (H.264 + AAC)** y **WebM (VP9/AV1 + Opus)** con selección de resolución, FPS, calidad/bitrate y rango de fotogramas. |
| **RF-22** | Exportación para Montaje Externo (Secuencia de Imágenes + Audio Final) | Alta (MVP) | Exportar todo el clip (o un rango) en una carpeta lista para editores externos (DaVinci Resolve, Premiere, After Effects, Blender, Kdenlive): **(1) Secuencia de imágenes sin pérdida en alta calidad** (PNG RGBA con opción de fondo transparente / canal alfa recto, escalado vectorial libre ej. 1080p, 4K o 2x/4x, y nomenclatura secuencial estándar `clip_000001.png`) y **(2) Pista de audio final mezclada** en formato sin pérdida **WAV PCM (48 kHz, 24-bit o 32-bit float)** sincronizada al fotograma exacto, junto a un manifiesto de metadatos (FPS, resolución, rango). En v1.0 se amplía con fotograma suelto SVG/PNG y GIF animado. |
| **RF-23** | Exportación de *Spritesheets* / Web | Baja (v1.2) | Exportar *spritesheet* PNG+JSON (para videojuegos) o paquete ligero reproducible en web (Canvas/SVG + Audio). |
| **RF-24** | Guardado, Recuperación y Deshacer | Alta (MVP) | Formato de proyecto propio (`.clr`), historial ilimitado de Deshacer/Rehacer (`Ctrl+Z`/`Ctrl+Y`) y autoguardado ante cierres inesperados. |
| **RF-25** | Exportación por Capas y *Stems* de Audio (Composición Avanzada) | Media (v1.0) | Permitir exportar secuencias PNG separadas por capa o grupo visible (ej. personajes con transparencia aparte del fondo) y pistas de audio independientes (*stems*: voces, música, SFX) en WAV para mezcla y composición profesional en software externo. |

---

## 4. Requisitos No Funcionales (RNF)

* **RNF-01 Rendimiento del Lienzo:** Renderizado interactivo constante a **60 FPS** (o tasa de refresco del monitor) durante el dibujo, zoom y reproducción previa de escenas con hasta 10.000 segmentos Bézier visibles.
* **RNF-02 Baja Latencia de Trazo:** Tiempo de respuesta desde entrada de ratón/tableta gráfica hasta visualización en pantalla menor a **16 ms**.
* **RNF-03 Precisión Audiovisual:** Desfase máximo permitido (*A/V drift*) entre el audio y los fotogramas durante la exportación (tanto en video MP4/WebM como entre la secuencia de imágenes y el WAV maestro) menor a **5 ms** en capítulos de hasta 30 minutos de duración.
* **RNF-04 Estabilidad de Audio en Tiempo Real:** El hilo de audio nunca debe bloquearse por asignaciones de memoria del hilo de UI ni producir chasquidos (*underruns*) durante la reproducción normal.
* **RNF-05 Compatibilidad Multiplataforma:** Binarios nativos para Windows 10/11 (x64), macOS (Apple Silicon e Intel) y Linux (x64, X11/Wayland).
* **RNF-06 Consumo Eficiente de Recursos:** Arranque en frío en menos de 2 segundos y huella de memoria base menor a 150 MB en proyectos vacíos.
* **RNF-07 Soporte de Tabletas Gráficas:** Lectura de sensibilidad a la presión e inclinación (Wacom, Huion, XP-Pen) a través de las APIs nativas del sistema operativo.

---

## 5. Criterios de Éxito del MVP (Versión 0.1)

El MVP se considerará completado cuando un animador pueda realizar el siguiente flujo de principio a fin sin salir de la aplicación:
1. Crear un proyecto nuevo a 24 FPS en 1920x1080.
2. Importar una pista de voz en WAV o MP3 y ver su forma de onda en la línea de tiempo.
3. Dibujar un personaje en múltiples capas usando lápiz, pincel y bote de pintura, apoyándose en el *Onion Skin*.
4. Convertir partes del personaje en símbolos y aplicar al menos una interpolación de movimiento (*Classic Tween*).
5. Hacer *scrubbing* de audio para sincronizar la animación con la voz y previsualizar el resultado en tiempo real.
6. Exportar el clip terminado en cualquiera de los dos modos principales:
   * Un archivo `.mp4` reproducible en cualquier reproductor estándar y en YouTube con imagen nítida y sonido perfectamente sincronizado.
   * Un **paquete para montaje externo** (secuencia de imágenes PNG de alta calidad, con transparencia opcional, + pista de audio maestra `.wav` sin pérdida) que al importarse en un editor de video externo mantenga sincronización exacta de principio a fin.