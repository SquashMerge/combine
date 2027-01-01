// Stands in for Combine's page in the test of a copy: enough of it for the app's own quit question.
const { invoke, transformCallback } = window.__TAURI_INTERNALS__;
const at = (id) => document.getElementById(id);
const say = (text) => {
  const line = document.createElement('p');
  line.textContent = text;
  at('said').append(line);
};

at('comment').addEventListener('click', async () => {
  await invoke('set_unsent_comments', { count: 1 });
  say('One comment is unsent');
});
at('leave').addEventListener('click', () => invoke('answer_quit', { answer: 'leave' }));
at('fail').addEventListener('click', () => {
  console.log('about to fail');
  throw new Error('made up');
});
// The page's policy refuses it, so nothing goes out.
at('reach').addEventListener('click', () => fetch('https://example.invalid/').catch(() => say('It was refused')));
at('colours').addEventListener('click', () => {
  say(`It is ${matchMedia('(prefers-color-scheme: dark)').matches ? 'dark' : 'light'}`);
});
addEventListener('keydown', (event) => {
  if (event.metaKey) say(`Command with ${event.code}`);
});

const handler = transformCallback(() => {
  at('question').hidden = false;
  invoke('answer_quit', { answer: 'shown' });
});
await invoke('plugin:event|listen', { event: 'quit-requested', target: { kind: 'Any' }, handler });
say('The page is ready');
