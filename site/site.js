const root = document.documentElement;
const all = (selector, inside = document) => [...inside.querySelectorAll(selector)];

// Type and paper. Pictures of the app are kept once for each paper.
const press = (name, value) =>
  all(`#type button[data-${name}]`).forEach((b) => b.setAttribute('aria-pressed', b.dataset[name] === value));

const sizes = { small: [20, 29], medium: [22, 32], large: [25, 36] };

function setPaper(paper) {
  root.dataset.paper = paper;
  press('paper', paper);
  all('img[data-shot]').forEach((img) => {
    const file = (shape) => `img/${img.dataset.shot}-${shape}-${paper}.webp`;
    img.previousElementSibling.srcset = file(img.dataset.shape ?? 'n');
    img.src = file('w');
  });
  document.querySelector('meta[name=theme-color]').content = getComputedStyle(root).getPropertyValue('--page');
}

document.querySelector('#type').addEventListener('click', (event) => {
  const button = event.target.closest('button');
  if (!button) return;
  const { paper, face, size } = button.dataset;
  if (paper) setPaper(paper);
  if (face) {
    root.dataset.face = face;
    press('face', face);
  }
  if (size) {
    const sample = document.querySelector('.sample');
    sample.style.setProperty('--size', `${sizes[size][0]}px`);
    sample.style.setProperty('--lead', `${sizes[size][1]}px`);
    press('size', size);
  }
});

// The shelf. A cover grows from its place on the shelf to stand beside its first page.
const books = all('.book');
const dialog = document.querySelector('#open');
const [front, page] = [dialog.querySelector('.front'), dialog.querySelector('article')];
let at = 0;

const change = (update) => (document.startViewTransition ? document.startViewTransition(update).finished : Promise.resolve(update()));

function show(index) {
  at = (index + books.length) % books.length;
  const book = books[at];
  const cover = book.querySelector('.cover').cloneNode(true);
  cover.style.viewTransitionName = '';
  if (book.lang) cover.lang = book.lang;
  front.replaceChildren(cover);
  page.replaceChildren(document.getElementById(book.dataset.book).content.cloneNode(true));
  page.scrollTop = dialog.scrollTop = 0;
  dialog.setAttribute('aria-label', book.getAttribute('aria-label'));
}

async function grow(index) {
  const cover = books[index].querySelector('.cover');
  cover.style.viewTransitionName = 'cover';
  await change(() => {
    cover.style.viewTransitionName = '';
    show(index);
    dialog.showModal();
  });
}

function close() {
  const book = books[at];
  const cover = book.querySelector('.cover');
  change(() => {
    dialog.close();
    front.replaceChildren();
    book.scrollIntoView({ block: 'nearest', inline: 'nearest' });
    cover.style.viewTransitionName = 'cover';
    book.focus({ preventScroll: true });
  }).finally(() => (cover.style.viewTransitionName = ''));
}

books.forEach((book, index) => book.addEventListener('click', () => grow(index)));
dialog.addEventListener('cancel', (event) => (event.preventDefault(), close()));
dialog.querySelector('form').addEventListener('submit', (event) => (event.preventDefault(), close()));
dialog.addEventListener('click', (event) => {
  const by = Number(event.target.dataset.turn);
  if (by) show(at + by);
});
dialog.addEventListener('keydown', (event) => {
  const by = { ArrowRight: 1, ArrowLeft: -1 }[event.key];
  if (by) show(at + by);
});
