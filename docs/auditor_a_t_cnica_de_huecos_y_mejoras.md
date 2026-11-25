# Auditoría Técnica: Huecos, Inconsistencias y Mejoras Pendientes
**Proyecto:** Celari  
**Alcance revisado:** Documentos `01_PRD` a `05_Especificacion_UI_UX`  
**Objetivo:** Detectar contradicciones internas, vacíos arquitectónicos y carencias funcionales antes de iniciar la Fase 0.

---

## 1. Resumen Ejecutivo

La documentación actual establece una base sólida de visión, modularidad en Cargo y estética visual. Sin embargo, al revisarla con rigor de ingeniería y desde el flujo real de un animador que produce un capítulo completo, aparecen **5 bloques de huecos críticos** que conviene cerrar antes del *kickoff*:

1. **Contradicciones directas entre documentos** (el alcance del "MVP", cuándo entra el Bote de Pintura y una colisión en la tecla `Espacio`).
2. **Herramientas esenciales ausentes para hacer capítulos reales** (Cámara virtual, importación de fondos/storyboards en imagen, paletas de colores vinculados y *Frame Picker* para *lip-sync*).
3. **Vacíos en el motor vectorial y de datos** (diferencia entre trazo de Lápiz y relleno de Pincel, indexación espacial para *hit-testing*, texto/fuentes e invariantes de fotogramas).
4. **Cuellos de botella ocultos en audio y exportación** (consumo de RAM en episodios de 30 minutos, clics en *audio scrubbing*, conversión de color `sRGB` a `BT.709` y *readback* GPU$\rightarrow$CPU).
5. **Omisiones operativas en el plan de proyecto** (tamaño de equipo no especificado, ausencia de *Non-Goals* y distribución/firma de binarios).

---

## 2. Inconsistencias Directas Entre Documentos (A Corregir Primero)

Estos conflictos provocarían bloqueos o malas interpretaciones desde la primera semana de desarrollo:

| # | Contradicción detectada | Dónde ocurre | Impacto y solución recomendada |
| :--- | :--- | :--- | :--- |
| **C-01** | **Definición incompatible de "MVP"** | `01_PRD` (Sec. 5) vs. `04_Hoja_de_Ruta` (Fase 1) | El PRD exige en el MVP: audio con *scrubbing*, símbolos, *Classic Tween* y exportación `.mp4`. Sin embargo, la Hoja de Ruta etiqueta la Fase 1 (semanas 4–9) como "MVP" sin ninguno de esos cuatro elementos (los reparte entre Fase 2 y Fase 3). **Solución:** Renombrar Fase 1 a **Alpha 1 (Dibujo y Timeline)**, Fase 2 a **Alpha 2 (Símbolos y Tweens)** y declarar la **Fase 3 como el verdadero MVP funcional**. |
| **C-02** | **Bote de Pintura (`RF-04`) sin motor de relleno en Fase 1** | `01_PRD` (`RF-04` Alta/MVP) vs. `04_Hoja_de_Ruta` (Fase 3) | El PRD marca el Bote de Pintura con cierre de huecos como prioridad MVP, pero el roadmap lo desplaza a Fase 3 junto con *Merge Drawing*. Además, no se define cómo funciona el Bote de Pintura en modo *Object Drawing* (¿cambia el color de relleno de formas cerradas existentes?). **Solución:** Definir Fase 1 con *Relleno de objetos cerrados* y Fase 3 con *Flood-Fill planar con cierre de huecos*. |
| **C-03** | **Colisión de atajo en la tecla `Espacio`** | `05_Especificacion_UI_UX` (Sec. 4) | `Espacio` está asignado simultáneamente a **Reproducir / Pausar** y a **Paneo temporal del lienzo (`Espacio` + arrastrar)**. Resolverlo por tiempo de pulsación introduce latencia molesta al reproducir. **Solución:** Seguir la convención histórica de Flash: `Enter` para Reproducir/Pausar y `Espacio` reservado en exclusiva para la herramienta Mano (paneo). |
| **C-04** | **Orden Z de capas sin decidir** | `03_Modelo_Datos` (Sec. 2.1) | El código especifica `layers: Vec<Layer> // Ordenadas de abajo hacia arriba (o viceversa por convención Z)`. Dejar esto abierto garantiza errores de renderizado y máscaras invertidas. **Solución:** Fijar formalmente el estándar: índice `0` = capa inferior (fondo), renderizado de `0` a `len-1` (*painter's algorithm*), y la UI invierte la lista visualmente para mostrar el primer plano arriba. |
| **C-05** | **Imágenes / Bitmaps mencionados pero inexistentes** | `03_Modelo_Datos` (Sec. 2) | El comentario de `Project` dice `library: Library // Símbolos, recursos de audio y bitmaps`, pero `Library` no tiene campo para imágenes, `DisplayElement` no tiene variante `Bitmap`, y el `.clr` no tiene carpeta `assets/images/`. **Solución:** Especificar formalmente el soporte de imágenes raster (ver hueco F-02). |

---

## 3. Huecos Funcionales (Desde la Perspectiva de un Animador)

Si un artista intenta producir un episodio real de dibujos animados con las especificaciones actuales, chocará con estas ausencias:

### F-01. Ausencia de Cámara Virtual (*V-Cam* / Capa de Cámara)
En dibujos animados los planos requieren paneos suaves, acercamientos (*zoom-in*), sacudidas de cámara (*camera shake*) y profundidad *parallax*. Sin una **Capa de Cámara** dedicada (transformación global con soporte de *Classic Tween*), el animador se vería obligado a meter todas las capas de la escena dentro de un símbolo gigante solo para hacer un zoom.
* **Acción:** Añadir `CameraTrack` (opcional por escena) al modelo de datos y una herramienta de Cámara en Fase 2.

### F-02. Importación de Imágenes Raster (Fondos, Storyboards y Referencias) y SVG
Casi nadie dibuja fondos complejos en vector puro dentro del editor; lo habitual es pintar fondos en Krita/Photoshop/Procreate e importarlos en PNG/JPG, o importar bocetos de *storyboard* en una capa guía para calcar encima.
* **Acción:** Añadir `RF-25` (Importación de PNG/JPG/WebP como capas de imagen o referencia no exportable) y `assets/images/` en el paquete `.clr`.

### F-03. Paletas de Colores Vinculados (*Swatches* / Colores de Personaje)
En series animadas, si el creador decide en el minuto 4 del episodio cambiar el tono de la chaqueta del protagonista, sin **colores vinculados por ID** tendría que repintar manualmente cientos de fotogramas.
* **Acción:** Introducir `ColorSwatchId` en `celari-model` para que los trazos y rellenos puedan referenciar un color de paleta del proyecto (con actualización instantánea en toda la serie) en lugar de guardar solo valores `RGBA` literales.

### F-04. Selector Visual de Fotogramas (*Frame Picker*) para *Lip-Sync*
El PRD incluye `SingleFrame` en los Símbolos Gráficos (`RF-15`), lo cual es excelente. Sin embargo, elegir la boca correcta escribiendo un número de fotograma a mano es muy lento. El flujo moderno estilo Flash/Animate depende de un panel **Frame Picker** que muestra miniaturas de todos los fotogramas del símbolo (ej. bocas A, E, I, O, U, F, M, reposo) para insertarlos con un solo clic mientras se hace *scrubbing* de audio.
* **Acción:** Incluir el panel *Frame Picker* en la especificación UI (`05`) y en Fase 2.

### F-05. Falta de una Sección Explícita de "Fuera de Alcance" (*Non-Goals*)
Flash era famoso también por ActionScript, juegos interactivos, botones y código. Si no se declara explícitamente qué **NO** es **Celari** (al menos en v1.x), el equipo corre riesgo de *scope creep*.
* **Acción:** Añadir sección *Fuera de Alcance* en el PRD: sin motor de scripting interactivo (ActionScript/JS), sin exportación SWF, sin rigging de huesos deformables (*mesh deformation*) en v1.0, sin edición 3D y sin colaboración en tiempo real.

---

## 4. Huecos Técnicos en Arquitectura y Modelo de Datos

### A-01. Diferencia Fundamental entre Lápiz (Trazo) y Pincel (Relleno Variable)
En el flujo clásico de Flash:
* El **Lápiz (`Y`)** genera un **trazo central** (*centerline stroke*) de grosor uniforme o perfilado, editable curvando la línea.
* El **Pincel (`B`)** con sensibilidad de presión genera una **forma cerrada rellena** (*filled contour*) que puede borrarse parcialmente, fusionarse y rellenarse.
Actualmente `02_Arquitectura` solo habla de ajustar puntos con `kurbo::fit_to_bezpath_opt`, pero **convertir una polilínea con presión variable $(x, y, p)$ en un contorno Bézier limpio sin auto-intersecciones en curvas cerradas** es un problema geométrico no trivial que `kurbo` no resuelve de serie.
* **Acción:** Definir el algoritmo de expansión de pincel en `celari-vector` (ej. envolvente de discos / *variable-width stroke outline* + unión booleana vía `i_overlay` o `linesweeper` al soltar el trazo) y definir las estructuras concretas de `VectorGroup`, `StrokeStyle` (grosor, remates *caps*, uniones *joins*) y `FillStyle` (sólido, degradado lineal/radial).

### A-02. Falta de Indexación Espacial para *Hit-Testing* y Selección
`RNF-01` exige 60 FPS con 10.000 segmentos Bézier. `vello_gpu` puede renderizarlos sin esfuerzo, pero en la CPU cada movimiento del ratón con la herramienta Selección (`V`) o Borrador (`E`) debe comprobar proximidad a curvas para resaltarlas o deformarlas. Iterar linealmente sobre 10.000 curvas cúbicas en cada evento de puntero hundirá el rendimiento.
* **Acción:** Incorporar una caché espacial efímera por fotograma activo (usando un R-Tree con el crate `rstar` o una rejilla espacial sobre las *bounding boxes* de curvas y objetos) dentro de `celari-vector` / `celari-app`.

### A-03. Consumo de RAM de Audio en Episodios Largos (30 Minutos)
`RNF-03` contempla capítulos de 30 minutos y `04_Hoja_de_Ruta` sugiere decodificar clips en RAM. Haciendo el cálculo para 4 pistas estéreo a $48000\text{ Hz}$ en `f32`:

$$30 \times 60 \times 48000 \times 2 \text{ canales} \times 4 \text{ bytes} \times 4 \text{ pistas} \approx 2.76 \text{ GB de RAM}$$

Esto dispararía el consumo de memoria en proyectos grandes y rompería la ligereza esperada (`RNF-06`).
* **Acción:** Definir una política híbrida en `celari-audio`:
  * Clips cortos ($< 30\text{ s}$, efectos SFX y diálogos troceados): decodificados íntegramente en RAM.
  * Clips largos ($\ge 30\text{ s}$, música o pista maestra de voz): lectura en *streaming* por bloques desde un hilo lector dedicado hacia un *ring buffer* (o archivo de caché PCM mapeado con `memmap2`).

### A-04. Detalles de *Audio Scrubbing* sin Clics Digitales
Al arrastrar el cabezal fotograma a fotograma, cortar bruscamente un fragmento de $41.6\text{ ms}$ (1 fotograma a 24 FPS) produce discontinuidades de amplitud que suenan como chasquidos molestos. Además, no se especifica el comportamiento cuando el usuario mueve el ratón más rápido que 1x o hacia atrás.
* **Acción:** Especificar en `celari-audio` un **reproductor de granos de *scrubbing***: al entrar en un nuevo fotograma $f$, disparar una ventana de audio de duración $1/\text{FPS}$ (o mínimo $45\text{ ms}$) con una envolvente suave de entrada/salida (*fade-in/out* de $3\text{ ms}$ tipo Hann) y *crossfade* si el usuario cambia de fotograma antes de terminar el grano anterior.

### A-05. FPS como Fracción Racional vs. Punto Flotante (`f64`)
En `03_Modelo_Datos`, `StageSettings` usa `fps: f64` y menciona `23.976`. Representar tasas NTSC con `f64` genera errores acumulativos al pasar los parámetros a FFmpeg (`-r`) y complica el cálculo exacto de muestras.
* **Acción:** Cambiar `fps` a una fracción racional entera `FrameRate { num: u32, den: u32 }` (ej. $24/1$, $30/1$, $24000/1001$), igual que el estándar interno de FFmpeg y Matroska/MP4.

### A-06. Invariantes Redundantes en `BTreeMap<u32, Keyframe>`
Guardar `duration: u32` dentro de cada `Keyframe` mientras las claves del `BTreeMap` son las posiciones absolutas `u32` permite estados inválidos (por ejemplo, que el *keyframe* en el fotograma $0$ diga durar $10$ y exista otro en el fotograma $5$). Tampoco queda claro cómo distinguir un "fotograma clave vacío" (que limpia el lienzo) del "fin de la capa".
* **Acción:** Documentar y blindar en `celari-model` la invariante estricta para todo par consecutivo de claves $(k_i, k_{i+1})$:

$$k_i + d_i \le k_{i+1}$$

donde $d_i \ge 1$ es la duración del fotograma clave $i$. Si $k_i + d_i < k_{i+1}$, el intervalo $[k_i + d_i, k_{i+1})$ significa explícitamente ausencia de fotogramas en esa capa (igual que en Flash). Todas las mutaciones de *timeline* deben pasar por métodos encapsulados que verifiquen esta invariante.

### A-07. Motor de Texto y Portabilidad de Fuentes
`DisplayElement::Text` aparece en el modelo de datos, pero **no existe ningún crate ni diseño para tipografía** en `02_Arquitectura`. Además, si un usuario usa una fuente instalada en macOS y abre el `.clr` en Linux, el texto cambiará de tamaño o desaparecerá.
* **Acción:** Seleccionar el stack de texto del propio ecosistema Linebender (`parley` + `skrifa` + `fontique`), que integra de forma nativa con `vello`, y definir una política de fuentes: sustitución con aviso al abrir + opción de **"Convertir texto a curvas" (`Ctrl+B`, clásico *Break Apart* de Flash)** y/o embebido opcional de subconjuntos de fuentes.

### A-08. Pipeline de Exportación: Color (`sRGB` $\rightarrow$ `BT.709`), Alfa y *Readback* GPU
Tres detalles críticos que suelen romper las primeras versiones de cualquier exportador de video:
1. **Colores lavados en MP4:** Al enviar RGBA (`sRGB`) a FFmpeg para codificar en `yuv420p` (H.264), si no se pasan explícitamente las banderas de matriz de color (`-colorspace bt709 -color_primaries bt709 -color_trc iec61966-2-1` o `bt709`), los reproductores (especialmente QuickTime en macOS y navegadores) muestran los colores alterados.
2. **Alfa premultiplicado vs. recto:** `vello_gpu` produce texturas RGBA con alfa premultiplicado. Para exportar secuencias PNG con transparencia real (`RF-22`), hay que des-premultiplicar (*unpremultiply*) los píxeles antes de escribir el PNG; para MP4, hay que componer sobre el `background_color` del *Stage*.
3. **Rendimiento del *readback* GPU $\rightarrow$ CPU:** Llamar a `map_async` y esperar síncronamente en cada fotograma deja la GPU ociosa gran parte del tiempo. Conviene diseñar un **anillo de 2–3 *staging buffers* en `wgpu`** para solapar el renderizado del fotograma $f+1$ mientras se copia a FFmpeg el fotograma $f$.

### A-09. Recolección de Basura de Recursos con *Undo/Redo* y Portapapeles
* **Activos huérfanos:** Si el usuario importa un audio de 20 MB, lo elimina y guarda el `.clr`, no se debe borrar de disco en memoria mientras el comando siga en la pila de *Undo*, pero **sí** debe depurarse al compactar/guardar el `.clr` (o avisar si quedan activos sin usar en la Biblioteca).
* **Portapapeles estructurado:** Copiar y pegar fotogramas, capas completas o símbolos (incluso entre dos instancias o proyectos distintos de Celari) requiere definir un formato de serialización de fragmentos (*clipboard payload*) con resolución de colisiones de IDs y dependencias de símbolos.
* **Modos de fusión (*Blend Modes*):** Sombras (*Multiply*) y brillos (*Add/Screen*) son básicos en animación moderna y ya los soporta `vello`/`peniko`. Solo falta añadir `blend_mode: BlendMode` en `Layer` y `SymbolInstance`.

### A-10. Multi-monitor, HiDPI y Tabletas Gráficas
En Windows y macOS con pantallas mixtas (ej. monitor 4K al 150% + tableta con pantalla 1080p al 100%), desacoplar las coordenadas lógicas de `egui`, los píxeles físicos del *viewport* `wgpu`/`vello` y los eventos crudos del *stylus* es una fuente frecuente de desfase del cursor (*offset bug*).
* **Acción:** Incluir pruebas explícitas de calibración HiDPI/multimonitor en el Spike de Fase 0 o Fase 4 y unificar todas las entradas a coordenadas normalizadas del *Stage* en un único adaptador.

---

## 5. Huecos en la Hoja de Ruta y Plan de Operaciones (`04`)

1. **Tamaño del equipo no vinculado a las 26 semanas:** El documento cita 4 perfiles (Tech Lead, Gráficos, Audio/Multimedia, UX/UI), pero el calendario no aclara si las 26 semanas asumen dedicación completa de esas 4 personas o de 1–2 desarrolladores. Si es un equipo de 1–2 personas, el plazo realista para llegar a Fase 4 con *Merge Drawing* incluido es de **10 a 14 meses**, no 6.
2. **Infravaloración de *Merge Drawing*:** Meter *Merge Drawing* (subdivisión planar Bézier) + Bote de Pintura con cierre de huecos + Audio completo + Exportación MP4/WebM todo junto en las **6 semanas de la Fase 3** es el mayor riesgo de retraso del proyecto. **Recomendación:** Desacoplar *Merge Drawing* a una fase independiente (Fase 3B o v1.1) para no bloquear el lanzamiento de la exportación con audio (que es el valor central del producto).
3. **Empaquetado, firma de código y telemetría local:** En Fase 4 se mencionan instaladores (`.msi`, `.dmg`, `AppImage`), pero faltan tareas obligatorias para distribuir apps de escritorio reales:
   * **Firma y notarización:** *Apple Developer Notarization* en macOS y certificado de firma en Windows (sin esto, macOS bloquea la ejecución por defecto y Windows SmartScreen alerta de virus).
   * **Logs y *Crash Reporter* local:** Guardar trazas estructuradas (`tracing`) y *panic hooks* en disco para que, si un usuario sufre un cierre inesperado, pueda adjuntar el log y el archivo de recuperación.
   * **Integración del binario FFmpeg:** Falta definir el mecanismo exacto de descarga/verificación SHA-256 o empaquetado por plataforma (x64 vs arm64) y qué pasa si el usuario está sin conexión.

---

## 6. Plan de Acción Recomendado (Orden de Actualización)

Para dejar la especificación lista para producción antes de comenzar la Fase 0, sugiero ejecutar estos ajustes en orden:

1. **Alinear el alcance (`01_PRD` y `04_Hoja_de_Ruta`):**
   * Unificar la definición de MVP, añadir sección *Fuera de Alcance*, incorporar Cámara Virtual, Importación de PNG/SVG, *Swatches* vinculados y *Frame Picker*.
   * Sacar *Merge Drawing* de la ruta crítica del MVP para liberar la exportación con audio cuanto antes.
2. **Cerrar el diseño técnico (`02_Arquitectura` y `03_Modelo_Datos`):**
   * Fijar orden Z de capas, `FrameRate` racional, invariante $k_i + d_i \le k_{i+1}$, stack de texto (`parley`/`skrifa`), índice espacial (`rstar`), política de *streaming* de audio para archivos largos, envolvente de *scrubbing*, `BlendMode` y pipeline de color `BT.709` en FFmpeg.
3. **Corregir UX (`05_Especificacion_UI_UX`):**
   * Separar `Enter` (Reproducir) de `Espacio` (Panear), añadir controles de Cámara y panel *Frame Picker* en la vista de Biblioteca/Propiedades.