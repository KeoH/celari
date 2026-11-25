# Arquitectura Técnica y Stack Tecnológico (Rust)
**Proyecto:** Celari  
**Versión:** 1.2  

---

## 1. Filosofía Arquitectónica

Construir una aplicación creativa en Rust exige desacoplar estrictamente el **núcleo determinista** (modelo de datos, geometría vectorial, evaluación de línea de tiempo y mezcla de audio) de la **interfaz gráfica** y del **hardware de salida**.

Este desacoplamiento permite:
1. Renderizar exactamente la misma escena tanto en tiempo real en la GPU del editor como en modo *headless* (sin ventana) para la exportación de video, secuencias de imágenes de alta resolución o pruebas automatizadas.
2. Evaluar el audio con el mismo motor de mezcla para la reproducción interactiva y para el volcado *offline* al archivo MP4/WebM o a la pista maestra WAV sin pérdida.
3. Mantener el hilo de audio en tiempo real libre de bloqueos y asignaciones dinámicas (*lock-free*).

---

## 2. Estructura del Workspace de Cargo

El repositorio se organizará como un **Cargo Workspace** modular con límites de dependencias estrictos:

```text
celari/
├── Cargo.toml                  # Definición del workspace
└── crates/
    ├── celari-model/           # Estructuras de datos, serialización (.clr), historial Undo/Redo
    ├── celari-vector/          # Geometría Bézier, suavizado, booleanos, Merge Drawing, flood-fill
    ├── celari-timeline/        # Evaluación de fotogramas, símbolos anidados, interpolación (tweens)
    ├── celari-audio/           # Decodificación, mixer en tiempo real, scrubbing y renderizado offline
    ├── celari-render/          # Traducción del grafo de escena a comandos de renderizado 2D (GPU/CPU)
    ├── celari-export/          # Pipeline de exportación (Secuencia PNG + WAV, MP4, WebM, SVG)
    └── celari-app/             # Binario ejecutable: GUI, gestión de ventanas, tableta y atajos
```

---

## 3. Evaluación y Selección del Stack en Rust

### 3.1 Interfaz de Usuario (GUI)
Se evaluaron las principales alternativas maduras del ecosistema Rust actual (`egui`, `GPUI`, `Slint`, `Iced` y `Tauri`):

* **Recomendación principal: `egui` (vía `eframe` / `wgpu` + `egui_dock`).**
  * **Por qué:** Los editores creativos (como Blender o Flash) requieren paneles acoplables (*docking*), rejillas personalizadas de línea de tiempo con miles de celdas interactivas, inspectores de propiedades densos y una integración directa con texturas `wgpu` para incrustar el lienzo vectorial a 60+ FPS. `egui` ofrece el ciclo de desarrollo más rápido, licencia permisiva (MIT/Apache-2.0), excelente rendimiento para herramientas de escritorio y control absoluto sobre widgets a medida (como la rejilla del *timeline* y las curvas de *easing*).
  * **Alternativa a evaluar en Fase 0:** `GPUI` (el framework nativo en GPU de Zed) si el equipo prioriza animaciones de UI ultrarrápidas y estilo visual más refinado, asumiendo mayor coste inicial para construir widgets complejos como *docking* y selectores de color.
  * **Descartados para el core:** `Tauri` (sobrecarga de WebView y puente IPC para un lienzo vectorial nativo de baja latencia) y `Slint` (licencia dual GPLv3/Comercial puede restringir modelos de distribución cerrados si no se adquiere licencia comercial).

### 3.2 Motor de Renderizado Vectorial 2D
* **Recomendación principal: `vello` (`vello_gpu` vía `wgpu`) + `vello_cpu` (respaldo/CPU) + `kurbo` + `peniko`.**
  * **Por qué:** El ecosistema Linebender (`kurbo` para primitivas geométricas y curvas Bézier, `peniko` para estilos de relleno/trazo/gradientes, y `vello` para renderizado 2D basado en *compute shaders* en `wgpu`) está escrito 100% en Rust, evita enlazar dependencias gigantes en C++ (como Skia) y ofrece un rendimiento excepcional en escenas con miles de trazos vectoriales y antialiasing de alta calidad.
  * **Respaldo sin GPU / Exportación determinista:** `vello_cpu` (o `tiny-skia`) permite renderizar en sistemas sin soporte de *compute shaders* modernos o en servidores CI sin GPU.
  * **Alternativa:** `skia-safe` (bindings a Skia de Google). Extremadamente maduro y completo (efectos de filtro, texto avanzado), pero complica significativamente la compilación cruzada y el tamaño del binario.

### 3.3 Geometría Vectorial Avanzada y *Merge Drawing*
Uno de los mayores retos técnicos al replicar Flash es su modelo de dibujo vectorial: dibujar líneas que se cortan entre sí, rellenar huecos con el bote de pintura y arrastrar segmentos para curvarlos.
* **Primitivas y ajuste de curvas:** `kurbo` (curvas cuadráticas y cúbicas de Bézier, cálculo de punto más cercano para la herramienta de selección directa y simplificación de trazos a mano alzada).
* **Operaciones booleanas y subdivisión planar:**
  * `flo_curves`: Muy útil por incluir intersecciones de curvas Bézier, expansión de trazos (*stroke-to-path*) y algoritmos de **relleno vectorial (*vector flood fill*)**, clave para la herramienta Bote de Pintura.
  * `linesweeper` / `i_overlay`: Alternativas especializadas de alto rendimiento en Rust para operaciones booleanas robustas (unión, intersección, diferencia) sobre curvas Bézier y polígonos sin fallos de precisión numérica.
* **Estructura interna recomendada:** Para el modo *Merge Drawing*, implementar un **Grafo Planar de Semi-Aristas (*Half-Edge / DCEL Planar Subdivision*)** sobre curvas Bézier en `celari-vector`. Esto permite que al trazar una línea sobre un relleno, el grafo divida la cara en dos regiones independientes de forma instantánea.

### 3.4 Motor de Audio y Sincronización
* **Decodificación de archivos:** `symphonia` (100% Rust, soporta WAV, MP3, OGG Vorbis, FLAC, AAC/MP4 sin dependencias nativas).
* **Salida de audio de baja latencia:** `cpal` (interfaz multiplataforma sobre WASAPI, CoreAudio, ALSA/PipeWire).
* **Gestión de reproducción o motor propio:**
  * Se puede iniciar con `kira` (que ya envuelve `cpal` + `symphonia` y ofrece relojes precisos, *tweens* de volumen y sub-pistas) para prototipado rápido, **o construir un mezclador propio ligero sobre `cpal` + `rtrb`** (cola *lock-free* SPSC).
  * **Recomendación técnica:** Construir un mezclador PCM propio de punto flotante (`f32`, $48000\text{ Hz}$ estéreo) en `celari-audio` respaldado por `cpal` y `symphonia`. **Motivo:** Para el *audio scrubbing* (reproducir un bloque corto de audio en bucle o barrido al arrastrar el ratón sobre un fotograma) y para garantizar **exactitud de muestra idéntica** entre la vista previa y la exportación *offline*, un mezclador determinista controlado por índice de muestra (*sample clock*) es indispensable.
  * **Remuestreo (*Resampling*):** `rubato` para convertir cualquier audio importado (ej. $44100\text{ Hz}$) a la frecuencia maestra del proyecto ($48000\text{ Hz}$) con alta calidad.

### 3.5 Exportación Multimedia (Montaje Externo y Video Cerrado)

`celari-export` implementará dos pipelines complementarios sobre una misma fuente de evaluación de fotogramas y mezcla de audio:

#### 3.5.1 Exportación para Montaje Externo (100% Rust Puro — Sin FFmpeg)
Pensada para artistas que completan la edición, composición o etalonaje en software externo (DaVinci Resolve, Premiere Pro, After Effects, Blender VSE, Kdenlive). Al no depender de FFmpeg, garantiza máxima calidad sin pérdida, cero problemas de licencias y funcionamiento garantizado sin binarios externos:
* **Secuencia de imágenes sin pérdida (`png` + `rayon`):**
  * Al ser contenido vectorial, el renderizador (`vello_gpu` / `vello_cpu`) permite escalar el *Stage* de forma arbitraria antes de rasterizar (ej. proyecto editado a 1080p exportado a 4K UHD o factor $2\times$/$4\times$ sin pérdida de nitidez).
  * **Gestión correcta de transparencia:** Si el usuario activa fondo transparente, el pipeline realiza la des-premultiplicación de color (*unpremultiply alpha*) sobre el *framebuffer* de `vello` para escribir **alfa recto (*straight RGBA*)**, estándar exigido por los editores de video y PNG.
  * **Codificación paralela:** Los fotogramas rasterizados se comprimen a PNG en paralelo mediante `rayon` siguiendo nomenclatura estándar con relleno de ceros (`{prefijo}_000001.png`, `{prefijo}_000002.png`, ...).
* **Pista de audio final sin pérdida (`hound`):**
  * El mezclador *offline* de `celari-audio` vuelca la mezcla estéreo final directamente a un archivo **WAV PCM ($48000\text{ Hz}$, 24-bit entero o 32-bit *float*)** con un total exacto de $S_{\text{total}} = s_{\text{start}}(N)$ muestras para coincidir con el último fotograma del clip.
  * En v1.0, el mismo bucle de exportación soporta la salida por capas de video separadas (secuencias PNG independientes por capa/grupo) y *stems* de audio por pista WAV.
* **Estructura de salida generada:**
  ```text
  export_escena_01/
  ├── frames/
  │   ├── escena_01_000001.png
  │   ├── escena_01_000002.png
  │   └── ...
  ├── audio/
  │   └── escena_01_master_48khz_24bit.wav
  └── manifest_export.json     # FPS exacto, resolución, rango de fotogramas y lista de activos
  ```

#### 3.5.2 Exportación de Video Cerrado (MP4 / WebM)
Para exportar MP4 (H.264 + AAC) y WebM (VP9/AV1 + Opus) existen tres estrategias principales en Rust:

| Estrategia | Crates / Herramientas | Ventajas | Inconvenientes |
| :--- | :--- | :--- | :--- |
| **A. Subproceso FFmpeg (*Sidecar CLI*)** *(Recomendada para MVP y licenciamiento)* | `std::process::Command` enviando fotogramas RGBA crudos por `stdin`/pipe y pista PCM mezclada por archivo temporal o pipe dedicado. | Aislamiento total de fallos; evita conflictos de licencia GPL/LGPL al distribuir binarios; soporta aceleración por hardware (`nvenc`, `videotoolbox`, `vaapi`) de forma trivial; compilación en Rust instantánea. | Requiere empaquetar el binario de `ffmpeg` junto al instalador o permitir al usuario señalar su ruta. |
| **B. Bindings nativos (`ffmpeg-next`)** | `ffmpeg-next` (v9.x, compatible con FFmpeg moderno) | Todo ocurre en memoria (*in-process*), sin tuberías OS ni procesos externos; control fino de paquetes. | Compilación compleja en Windows/macOS; restricciones de licencias GPL si se habilita `libx264` estáticamente. |
| **C. Rust Puro (Sin FFmpeg)** | `rav1e` (AV1), `mp4` / `matroska`, `opus` | 100% libre de dependencias C, binario único. | Falta codificador H.264/AAC libre de patentes rápido en Rust puro; AV1 en CPU es lento para exportaciones largas. |

**Decisión arquitectónica:** Definir un *trait* `ExportBackend` en `celari-export` con dos implementaciones principales para el MVP:
1. **`ImageSequenceAudioBackend` (100% Rust puro):** Secuencia PNG de alta calidad + WAV maestro (y *stems*/capas en v1.0).
2. **`FfmpegSidecarBackend`:** Codificación y *muxing* a MP4 (H.264/AAC) y WebM (VP9/Opus), dejando la puerta abierta a `ffmpeg-next` o un backend nativo WebM/AV1 en el futuro.

---

## 4. Arquitectura de Concurrencia y Flujo de Datos

Para garantizar 60 FPS en el lienzo y audio sin cortes, la aplicación separa el trabajo en cuatro dominios de hilos:

```text
+-------------------------------------------------------------------+
|                     HILO PRINCIPAL (UI / wgpu)                    |
|  - Eventos de ratón / teclado / tableta gráfica                   |
|  - Renderizado GUI (egui) + Renderizado Escenario (vello_gpu)     |
|  - Ejecución de Comandos (Command Pattern -> Undo/Redo)           |
+---------------------------+---------------------------------------+
                            |
        +-------------------+--------------------+
        | (Canal Lock-Free  |                    | (Arc<ProjectSnapshot>
        |  rtrb / Atomics)  |                    |  inmutable para export)
        v                   v                    v
+-------------------+ +------------------+ +------------------------+
| HILO DE AUDIO RT  | | POOL DE WORKERS  | | PIPELINE DE EXPORTACIÓN|
| (cpal callback)   | | (rayon)          | | (Hilo dedicado)        |
| - Reloj Maestro   | | - Picos Waveform | | 1. Mezcla Audio Offline|
| - Mezcla PCM f32  | | - Autoguardado   | | 2. Render Frame a Frame|
| - Scrubbing       | | - Cálculos Merge | | 3. Salida PNG+WAV o    |
|                   | | - Compresión PNG | |    Pipe/Mux a FFmpeg   |
+-------------------+ +------------------+ +------------------------+
```

### 4.1 Sincronización del Reloj Maestro (*Audio-Driven Clock*)
Durante la reproducción dentro del editor, **el hilo de audio es la fuente de verdad del tiempo** (*master clock*), no el temporizador de la interfaz gráfica.
1. El hilo de audio mantiene un contador atómico `AtomicU64` con la muestra actual reproducida (`current_sample`).
2. En cada refresco de pantalla, el hilo de UI lee `current_sample` y calcula el fotograma exacto a renderizar:
   $$f = \left\lfloor \frac{\text{current\_sample} \cdot \text{FPS}}{f_s} \right\rfloor$$
   donde $f_s$ es la frecuencia de muestreo del proyecto (por defecto $48000\text{ Hz}$).
3. Si un fotograma vectorial complejo tarda demasiado en dibujarse en equipos modestos, el editor **salta fotogramas visuales** (*frame dropping*) en lugar de ralentizar el audio, manteniendo la sincronización labial intacta tal como hacía el modo *Stream* de Flash.

### 4.2 Patrón de Comandos (*Undo/Redo*)
Toda mutación del documento pasa por un objeto `Command` en `celari-model`:
* Las operaciones ligeras (mover un objeto, cambiar color, añadir keyframe) almacenan deltas pequeños.
* Las operaciones destructivas de dibujo (*Merge Drawing*) almacenan instantáneas comprimidas únicamente de la celda (*Keyframe*) afectada, evitando clonar el proyecto entero en RAM.

---

## 5. Integración de Tabletas Gráficas y Entradas

* `winit` (usado internamente por `eframe`) proporciona eventos básicos de puntero.
* Para soporte completo de presión e inclinación del lápiz (*stylus*) en Windows (Windows Ink / Wintab), macOS (`NSEvent` pressure) y Linux (Wayland `zwp_tablet_v2` / XInput2), se encapsulará un módulo `input-tablet` en `celari-app` usando crates nativos o *bindings* ligeros (`octotablet` o integración directa sobre los *handles* de ventana de `raw-window-handle`).
* **Suavizado de trazo en tiempo real:** Aplicar un filtro de estabilización exponencial (*lazy brush* / media móvil ponderada) sobre los puntos crudos antes de ajustarlos a curvas cúbicas Bézier con `kurbo::fit_to_bezpath_opt` al soltar el lápiz.