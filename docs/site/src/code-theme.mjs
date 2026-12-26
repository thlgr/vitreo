const theme = (type, c) => ({
  name: `vitreo-${type}`,
  type,
  colors: { 'editor.background': c.back, 'editor.foreground': c.ink },
  tokenColors: [
    { settings: { background: c.back, foreground: c.ink } },
    { scope: ['comment', 'punctuation.definition.comment'], settings: { foreground: c.faint } },
    { scope: ['punctuation', 'keyword.operator', 'meta.brace'], settings: { foreground: c.soft } },
    { scope: ['keyword', 'storage', 'keyword.operator.logical.rust'], settings: { foreground: c.blue } },
    { scope: ['string', 'constant.character', 'punctuation.definition.string'], settings: { foreground: c.green } },
    { scope: ['constant.numeric', 'constant.language', 'constant.other', 'meta.attribute'], settings: { foreground: c.amber } },
    { scope: ['entity.name.type', 'support.type', 'storage.type.numeric', 'entity.name.namespace', 'entity.name.tag'], settings: { foreground: c.teal } },
  ],
});

export const dark = theme('dark', {
  back: '#222429', ink: '#f0f2f5', soft: '#a7aeb9', faint: '#8b929d',
  blue: '#8ab8f7', green: '#a3cf9f', amber: '#e6bd82', teal: '#92cfd3',
});

export const light = theme('light', {
  back: '#ffffff', ink: '#15181d', soft: '#545b66', faint: '#6a717c',
  blue: '#1f5fbf', green: '#2d6b33', amber: '#8a5200', teal: '#1b6670',
});
