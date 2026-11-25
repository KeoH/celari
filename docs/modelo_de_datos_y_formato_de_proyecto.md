# Especificación del Modelo de Datos y Formato de Proyecto (`.clr`)
**Proyecto:** Celari  
**Versión:** 1.1  

---

## 1. Principios de Diseño del Modelo de Datos

El modelo de datos en `celari-model` debe cumplir tres requisitos clave:
1. **Identificadores estables:** Todas las entidades (capas, símbolos, clips de audio, formas) usan identificadores tipados (`Uuid` o índices generacionales en un *arena* como `slotmap`) para facilitar referencias seguras, deshacer/rehacer y serialización.
2. **Evaluación pura (*Stateless Evaluation*):** Dada una referencia inmutable al `Project`, un índice de `Scene` y un número de fotograma `frame: u32`, el motor `celari-timeline` debe producir siempre la misma `EvaluatedScene` (árbol de dibujo 2D listo para renderizar).
3. **Separación entre activos y referencias:** Los audios y los símbolos residen una sola vez en la Biblioteca (*Library*); la línea de tiempo solo almacena instancias ligeras que apuntan a ellos.

---

## 2. Estructuras Principales (Esquema en Rust)

```rust
pub struct Project {
    pub format_version: u32,
    pub metadata: ProjectMetadata,
    pub settings: StageSettings,      // Ancho, alto, FPS, color de fondo, sample_rate (48000)
    pub library: Library,             // Símbolos, recursos de audio y bitmaps
    pub scenes: Vec<Scene>,           // Escenas ordenadas secuencialmente
}

pub struct StageSettings {
    pub width: u32,                   // Ej. 1920
    pub height: u32,                  // Ej. 1080
    pub fps: f64,                     // Ej. 24.0 (soporta también 12.0, 23.976, 30.0, 60.0)
    pub background_color: ColorRgba8,
    pub audio_sample_rate: u32,       // Por defecto 48_000 Hz
}

pub struct Library {
    pub symbols: HashMap<SymbolId, Symbol>,
    pub audio_assets: HashMap<AudioAssetId, AudioAssetMeta>,
    pub folders: Vec<LibraryFolder>,
}
```

### 2.1 Escenas, Líneas de Tiempo y Capas
Tanto una `Scene` como un `Symbol` comparten la misma estructura `Timeline`, permitiendo **anidamiento recursivo** de animaciones (ej. un personaje caminando dentro de un símbolo, cuyas manos son a su vez otros símbolos).

```rust
pub struct Timeline {
    pub layers: Vec<Layer>, // Ordenadas de abajo hacia arriba (o viceversa por convención Z)
}

pub struct Layer {
    pub id: LayerId,
    pub name: String,
    pub kind: LayerKind,    // Normal, Guide, Mask, Masked { mask_id }, Folder, Audio
    pub visible: bool,
    pub locked: bool,
    pub outline_mode: bool,
    pub outline_color: ColorRgba8,
    pub keyframes: BTreeMap<u32, Keyframe>, // Clave = índice de fotograma (0-indexed)
}
```

> **Nota de diseño sobre `BTreeMap<u32, Keyframe>`:** Almacenar solo los fotogramas clave ordenados por su posición `frame_index` hace que extender un fotograma (`F5`) sea $O(1)$ en memoria y encontrar el fotograma activo en cualquier instante $t$ sea una búsqueda rápida $O(\log K)$ mediante `keyframes.range(..=t).next_back()`.

### 2.2 Fotogramas Clave, Contenido y *Tweens*

```rust
pub struct Keyframe {
    pub duration: u32,              // Número de fotogramas que abarca (>= 1)
    pub content: KeyframeContent,   // VectorLayerContent | AudioKeyframeContent | Empty
    pub tween: Option<TweenConfig>, // Si existe, interpola hacia el siguiente Keyframe
    pub label: Option<String>,      // Etiqueta de fotograma (útil para organización)
}

pub enum DisplayElement {
    /// Geometría vectorial agrupada u objeto de dibujo (Object Drawing)
    VectorObject(VectorGroup),
    /// Capa de dibujo fusionado (Merge Drawing: grafo planar de rellenos y trazos)
    PlanarCanvas(PlanarShapeGraph),
    /// Instancia de un símbolo de la biblioteca
    SymbolInstance(SymbolInstance),
    /// Texto vectorial (convertido a curvas al renderizar)
    Text(TextElement),
}

pub struct SymbolInstance {
    pub id: ElementId,
    pub symbol_id: SymbolId,
    pub transform: Transform2D,     // Traslación, rotación, escala, sesgado y punto pivote
    pub color_effect: ColorEffect,  // Alpha, brillo, tinte RGB
    pub playback: SymbolPlayback,   // Loop, PlayOnce, SingleFrame { frame: u32 }
    pub first_frame: u32,           // Fotograma inicial interno del símbolo
}
```

### 2.3 Modelo de Audio en la Línea de Tiempo

```rust
pub struct AudioKeyframeContent {
    pub clips: Vec<AudioClipPlacement>,
}

pub struct AudioClipPlacement {
    pub id: ClipId,
    pub asset_id: AudioAssetId,
    pub sync_mode: AudioSyncMode,   // Stream | Event | Stop
    pub trim_start_samples: u64,    // Recorte inicial dentro del archivo original
    pub trim_end_samples: Option<u64>,
    pub volume_db: f32,             // Ganancia en decibelios
    pub pan: f32,                   // -1.0 (izq) a 1.0 (der)
    pub fade_in_samples: u64,
    pub fade_out_samples: u64,
    pub loop_count: u32,            // 0 = sin bucle
}
```

---

## 3. Matemáticas de Interpolación y Sincronización

### 3.1 Curvas de Suavizado (*Easing*)
Para un fotograma actual $f$ situado entre un fotograma clave inicial $f_0$ y el siguiente $f_1$, el progreso lineal normalizado es:

$$u = \frac{f - f_0}{f_1 - f_0}, \quad u \in [0, 1]$$

El motor aplica una función de suavizado $E(u)$ definida mediante una curva cúbica de Bézier con puntos extremos $P_0 = (0, 0)$ y $P_3 = (1, 1)$, y puntos de control editables por el usuario $P_1 = (x_1, y_1)$ y $P_2 = (x_2, y_2)$:

$$B(t) = (1-t)^3 P_0 + 3(1-t)^2 t P_1 + 3(1-t) t^2 P_2 + t^3 P_3$$

Resolviendo $B_x(t) = u$ mediante el método de Newton-Raphson (con respaldo de bisección) se obtiene $t$, y el factor interpolado es $w = B_y(t)$.

### 3.2 Descomposición de Transformaciones 2D
Para evitar distorsiones o colapsos de escala al interpolar rotaciones (problema típico de interpolar directamente matrices $2 \times 3$), cada `Transform2D` almacena parámetros descompuestos:
* Posición $(x, y)$ y pivote $(p_x, p_y)$.
* Escala $(s_x, s_y)$.
* Sesgado (*skew*) $(\kappa_x, \kappa_y)$.
* Rotación continua $\theta$ en radianes (permitiendo indicar vueltas adicionales $N \cdot 2\pi$ en sentido horario o antihorario en el *Tween*).

La matriz afín final $M$ respecto al pivote se compone en orden determinista:

$$M = T(x, y) \cdot R(\theta) \cdot K(\kappa_x, \kappa_y) \cdot S(s_x, s_y) \cdot T(-p_x, -p_y)$$

### 3.3 Correspondencia Exacta Fotograma $\leftrightarrow$ Muestra de Audio
En la exportación *offline* y en el modo *Stream*, la posición inicial en muestras del audio asociado al fotograma $f$ se calcula con aritmética de alta precisión (`f64` redondeado al entero más cercano):

$$s_{\text{start}}(f) = \left\lfloor \frac{f \cdot f_s}{\text{FPS}} + 0.5 \right\rfloor$$

Para una animación de $N$ fotogramas totales, el número total de muestras de salida en el mezclador *offline* será exactamente $S_{\text{total}} = s_{\text{start}}(N)$, asegurando que las duraciones de los flujos de video y audio coincidan al milisegundo al hacer *muxing*.

---

## 4. Especificación del Formato de Archivo (`.clr`)

Para equilibrar portabilidad (un solo archivo que se puede enviar por correo o subir a la nube), velocidad de carga y facilidad de depuración, el archivo `.clr` será un **contenedor ZIP estándar sin compresión en los audios** (método `Stored` para MP3/OGG/WAV ya comprimidos o grandes, y `Deflate` para JSON).

### 4.1 Estructura Interna del Paquete `.clr`
```text
mi_capitulo.clr (Archivo ZIP)
├── manifest.json            # Metadatos, versión del esquema, configuración del Stage y lista de escenas
├── library.json             # Índice de símbolos y metadatos de recursos
├── scenes/
│   ├── scene_001.json       # Datos de línea de tiempo y vectores de la Escena 1
│   └── scene_002.json
├── symbols/
│   ├── sym_a1b2c3.json      # Definición de cada símbolo (permite carga diferida)
│   └── sym_d4e5f6.json
├── assets/
│   └── audio/
│       ├── voz_prota.wav    # Archivos de audio originales embebidos
│       └── efecto_golpe.ogg
└── cache/                   # (Opcional/Excluible) Miniaturas y picos de waveform precalculados
    └── thumbnail.png
```

### 4.2 Estrategia de Compatibilidad y Recuperación ante Fallos
1. **Guardado atómico:** Al guardar, se escribe primero en `mi_capitulo.clr.tmp` y solo al finalizar y validar el flujo se realiza un renombrado atómico (`std::fs::rename`), evitando archivos corruptos ante cortes de luz.
2. **Autoguardado en segundo plano:** Cada 3 minutos (configurable), un hilo *worker* serializa una instantánea ligera en el directorio temporal del usuario (`recovery/`).
3. **Versionado del esquema:** El campo `format_version` en `manifest.json` permite ejecutar migradores automáticos (`v1 -> v2`) al abrir proyectos antiguos en versiones futuras del editor.