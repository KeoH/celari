import { execFileSync } from 'node:child_process';
import { copyFileSync, existsSync, mkdirSync } from 'node:fs';
import { dirname, resolve } from 'node:path';
import { fileURLToPath } from 'node:url';

const __dirname = dirname(fileURLToPath(import.meta.url));
const docsRoot = resolve(__dirname, '..');
const hyperframesDir = resolve(docsRoot, 'hyperframes');
const videosDir = resolve(docsRoot, 'public', 'videos');
const gsapSrc = resolve(docsRoot, 'node_modules', 'gsap', 'dist', 'gsap.min.js');
const hfBin = resolve(docsRoot, 'node_modules', '.bin', 'hyperframes');

const SLUGS = [
  'dibujo-vectorial-y-curvas',
  'edicion-de-nodos-y-transformaciones',
  'animacion-cuadro-a-cuadro-y-papel-cebolla',
  'interpolacion-classic-tween-y-easing',
  'simbolos-biblioteca-y-paletas-vinculadas',
  'capas-modos-de-fusion-y-audio',
  'exportar-tu-animacion',
];

const requested = process.argv.slice(2);
const targets = requested.length > 0 ? requested : SLUGS;

if (!existsSync(gsapSrc)) {
  throw new Error(`No se encontró GSAP local en ${gsapSrc}. Ejecuta pnpm install primero.`);
}
if (!existsSync(hfBin)) {
  throw new Error(`No se encontró hyperframes CLI en ${hfBin}. Ejecuta pnpm install primero.`);
}

mkdirSync(videosDir, { recursive: true });

for (const slug of targets) {
  const compDir = resolve(hyperframesDir, slug);
  if (!existsSync(resolve(compDir, 'index.html'))) {
    throw new Error(`No existe composición Hyperframes en ${compDir}/index.html`);
  }

  const vendorDir = resolve(compDir, 'assets', 'vendor');
  mkdirSync(vendorDir, { recursive: true });
  copyFileSync(gsapSrc, resolve(vendorDir, 'gsap.min.js'));

  console.log(`\n=== Validando ${slug} ===`);
  const lintRaw = execFileSync(hfBin, ['lint', compDir, '--json'], {
    cwd: docsRoot,
    encoding: 'utf8',
  });
  const lintResult = JSON.parse(lintRaw);
  if (lintResult.errorCount > 0) {
    console.error(JSON.stringify(lintResult, null, 2));
    throw new Error(`hyperframes lint reportó ${lintResult.errorCount} error(es) en ${slug}`);
  }
  if (lintResult.warningCount > 0) {
    console.warn(`Advertencias en ${slug}:`, JSON.stringify(lintResult.findings, null, 2));
  }

  const outMp4 = resolve(videosDir, `${slug}.mp4`);
  const outPoster = resolve(videosDir, `${slug}-poster.jpg`);

  console.log(`=== Renderizando ${slug} -> ${outMp4} ===`);
  execFileSync(
    hfBin,
    ['render', compDir, '-f', '30', '-q', 'standard', '--crf', '23', '-w', '4', '-o', outMp4],
    {
      cwd: docsRoot,
      stdio: 'inherit',
    },
  );

  execFileSync(
    'ffmpeg',
    ['-y', '-ss', '6.2', '-i', outMp4, '-frames:v', '1', '-q:v', '3', outPoster],
    {
      cwd: docsRoot,
      stdio: 'inherit',
    },
  );
  console.log(`=== Póster generado: ${outPoster} ===`);
}
