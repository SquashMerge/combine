// Uses Combine's window as a screen reader does, by names and not by places:
//   osascript -l JavaScript app.js menu <item>            chooses an item of the app menu
//   osascript -l JavaScript app.js wait <seconds> <text>  waits until the window says the text
//   osascript -l JavaScript app.js press <button>         presses the last button of that name
//   osascript -l JavaScript app.js read                   prints what the window says
// The last button, since a dialog comes after what it lies over.

function run(argv) {
  const app = Application('System Events').processes.whose({ bundleIdentifier: 'com.squashmerge.combine' })[0];
  const of = (element, property) => {
    try {
      return String(element[property]() || '');
    } catch (_) {
      return '';
    }
  };
  const said = () => {
    let elements = [];
    try {
      elements = app.windows[0].entireContents();
    } catch (_) {
      // Not there yet, or drawn again meanwhile.
    }
    return elements.map((element) => {
      const role = of(element, 'role');
      const text = role === 'AXStaticText' ? of(element, 'value') : of(element, 'name') || of(element, 'description');
      return { element, role, text };
    }).filter(({ text }) => text !== '');
  };
  const print = (all) => all.map(({ role, text }) => `${role}: ${text}`).join('\n');

  const [what, ...rest] = argv;
  if (what === 'menu') {
    app.frontmost = true;
    delay(1);
    // The first one is Apple's.
    app.menuBars[0].menuBarItems[1].menus[0].menuItems.byName(rest[0]).click();
    return `chose ${rest[0]}`;
  }
  if (what === 'read') return print(said());
  if (what === 'press') {
    const found = said().filter(({ role, text }) => role === 'AXButton' && text === rest[0]).pop();
    if (found === undefined) throw new Error(`no button ${rest[0]}`);
    found.element.actions.byName('AXPress').perform();
    return `pressed ${rest[0]}`;
  }
  if (what === 'wait') {
    const end = Date.now() + 1000 * Number(rest[0]);
    let last = [];
    while (Date.now() < end) {
      last = said();
      if (last.map(({ text }) => text).join(' ').includes(rest[1])) return `it says: ${rest[1]}`;
      delay(1);
    }
    throw new Error(`it never said: ${rest[1]}\n${print(last)}`);
  }
  throw new Error('menu, wait, press or read');
}
