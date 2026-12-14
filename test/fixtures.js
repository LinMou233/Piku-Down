const fs = require('node:fs');
const path = require('node:path');

function deferred() {
  let resolve, reject;
  const promise = new Promise((yes, no) => {
    resolve = yes;
    reject = no;
  });
  return { promise, resolve, reject };
}

function node(tag = 'div') {
  const options = new Map();
  return {
    tag,
    children: [],
    value: '',
    textContent: '',
    disabled: false,
    hidden: false,
    dataset: {},
    style: {
      setProperty(name, value) {
        this[name] = value;
      },
    },
    classList: { toggle() {}, add() {}, remove() {} },
    append(...children) {
      for (const child of children) child.parent = this;
      this.children.push(...children);
    },
    replaceChildren(...children) {
      this.children = [];
      this.append(...children);
      if (this.tag === 'select') this.value = children[0]?.value ?? '';
    },
    remove() {
      this.parent.children = this.parent.children.filter((item) => item !== this);
    },
    get options() {
      return this.children;
    },
    get selectedOptions() {
      return this.options.filter((item) => item.value === String(this.value));
    },
    querySelector(key) {
      if (!options.has(key)) options.set(key, node('option'));
      return options.get(key);
    },
    setAttribute(key, value) {
      this[key] = value;
    },
    getAttribute(key) {
      return this[key];
    },
    removeAttribute(key) {
      delete this[key];
    },
    focus() {},
  };
}

function dom(filename = 'index.html') {
  const html = fs.readFileSync(path.join(__dirname, '../ui', filename), 'utf8');
  const nodes = new Map();
  for (const [match, tag, id] of html.matchAll(/<(\w+)\b[^>]*\bid="([^"]+)"[^>]*>/g)) {
    const item = node(tag);
    item.id = id;
    item.hidden = /\bhidden\b/.test(match);
    item.disabled = /\bdisabled\b/.test(match);
    nodes.set(id, item);
  }
  const $ = (id) => nodes.get(id);
  const document = {
    getElementById: $,
    createElement: node,
    body: node('body'),
    documentElement: node('html'),
    querySelectorAll: (selector) =>
      selector === '.view' ? [...nodes.values()].filter((item) => item.id.startsWith('view-')) : [],
    addEventListener() {},
    getAnimations() {
      return [];
    },
  };
  const window = {
    scrollY: 0,
    scrollTo({ top }) {
      this.scrollY = top;
    },
    matchMedia: () => ({ matches: false, addEventListener() {} }),
    dispatchEvent() {},
    addEventListener() {},
  };
  return { $, nodes, document, window };
}

module.exports = { dom, deferred };
