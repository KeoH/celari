import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';

export default defineConfig({
  markdown: {
    gfm: true,
  },
  integrations: [
    starlight({
      title: 'Celari Docs',
      description:
        'Guía de usuario, tutoriales paso a paso y referencia de Celari Studio, el editor de animación vectorial 2D.',
      defaultLocale: 'root',
      locales: {
        root: {
          label: 'Español',
          lang: 'es',
        },
      },
      logo: {
        src: './src/assets/celari-logo.svg',
        alt: 'Celari Studio',
      },
      components: {
        ThemeProvider: './src/components/ForceDarkThemeProvider.astro',
        ThemeSelect: './src/components/EmptyThemeSelect.astro',
      },
      customCss: ['./src/styles/celari-theme.css'],
      sidebar: [
        {
          label: 'Primeros pasos',
          items: [
            {
              label: 'Instalación y primer proyecto',
              slug: 'primeros-pasos/instalacion-y-primer-proyecto',
            },
            {
              label: 'Conociendo la interfaz',
              slug: 'primeros-pasos/conociendo-la-interfaz',
            },
          ],
        },
        {
          label: 'Tutoriales',
          items: [
            {
              label: 'Dibujo vectorial y curvas',
              slug: 'tutoriales/dibujo-vectorial-y-curvas',
            },
            {
              label: 'Edición de nodos y transformaciones',
              slug: 'tutoriales/edicion-de-nodos-y-transformaciones',
            },
            {
              label: 'Animación cuadro a cuadro y Papel Cebolla',
              slug: 'tutoriales/animacion-cuadro-a-cuadro-y-papel-cebolla',
            },
            {
              label: 'Interpolación Classic Tween y curvas Ease',
              slug: 'tutoriales/interpolacion-classic-tween-y-easing',
            },
            {
              label: 'Símbolos, Biblioteca y paletas vinculadas',
              slug: 'tutoriales/simbolos-biblioteca-y-paletas-vinculadas',
            },
            {
              label: 'Capas, modos de fusión y audio',
              slug: 'tutoriales/capas-modos-de-fusion-y-audio',
            },
            {
              label: 'Exportar tu animación',
              slug: 'tutoriales/exportar-tu-animacion',
            },
          ],
        },
        {
          label: 'Referencia',
          items: [
            {
              label: 'Atajos de teclado',
              slug: 'referencia/atajos-de-teclado',
            },
            {
              label: 'CLI Headless y Servidor MCP (IA)',
              slug: 'referencia/cli-headless-y-mcp',
            },
            {
              label: 'Formato de proyecto (.clr)',
              slug: 'referencia/formato-de-proyecto-clr',
            },
          ],
        },
      ],
    }),
  ],
});
