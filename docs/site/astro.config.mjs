import { defineConfig } from 'astro/config';
import starlight from '@astrojs/starlight';
import { dark, light } from './src/code-theme.mjs';
import { sidebar } from './src/sidebar.mjs';

export default defineConfig({
  integrations: [
    starlight({
      title: 'vitreo',
      favicon: '/icon.svg',
      customCss: ['./src/styles/custom.css'],
      sidebar,
      expressiveCode: {
        themes: [dark, light],
        useStarlightUiThemeColors: false,
        styleOverrides: {
          borderWidth: '0px',
          borderRadius: '12px',
          codeFontFamily: 'var(--sl-font-mono)',
          codeFontSize: '0.8125rem',
          codeLineHeight: '1.65',
          codePaddingBlock: '0.875rem',
          codePaddingInline: '1rem',
          focusBorder: 'var(--accent)',
          scrollbarThumbColor: 'var(--menu)',
          scrollbarThumbHoverColor: 'var(--knob)',
          frames: {
            frameBoxShadowCssValue: 'none',
            editorBackground: 'var(--panel)',
            terminalBackground: 'var(--panel)',
            terminalTitlebarBackground: 'var(--panel)',
            terminalTitlebarBorderBottomColor: 'transparent',
            terminalTitlebarDotsForeground: 'var(--knob)',
            inlineButtonBackground: 'var(--fill)',
            inlineButtonBackgroundIdleOpacity: '1',
            inlineButtonBackgroundHoverOrFocusOpacity: '1',
            inlineButtonBackgroundActiveOpacity: '1',
            inlineButtonBorderOpacity: '0',
            inlineButtonForeground: 'var(--soft)',
            tooltipSuccessBackground: 'var(--value)',
            tooltipSuccessForeground: 'var(--mark)',
          },
        },
      },
    }),
  ],
});
