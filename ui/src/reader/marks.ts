/** Marks search words in rendered text without changing the document. */

const NAME = "found";
const CURRENT = "found-current";
/** More marks than anyone looks at only slow the page down. */
const MOST = 5000;

/** Same rules as the search itself: words, or phrases in quotes. */
export function terms(words: string) {
  return words
    .split('"')
    .flatMap((part, index) => (index % 2 === 1 ? [part.trim()] : part.split(/\s+/)))
    .filter(Boolean)
    .map((term) => term.toLowerCase());
}

/** Mark all words below `root` and return the first match in `within`. */
export function mark(root: Element | null, words: string, within?: Element): Range | null {
  const list = terms(words);
  if (!root || list.length === 0) {
    clear();
    return null;
  }
  const all: Range[] = [];
  let first: Range | null = null;
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_TEXT);
  for (let node = walker.nextNode(); node; node = walker.nextNode()) {
    const text = node.textContent?.toLowerCase() ?? "";
    for (const term of list) {
      for (let at = text.indexOf(term); at >= 0; at = text.indexOf(term, at + term.length)) {
        const range = document.createRange();
        // Lower case can be longer than the original for a few letters.
        const length = node.textContent?.length ?? 0;
        range.setStart(node, Math.min(at, length));
        range.setEnd(node, Math.min(at + term.length, length));
        if (all.length < MOST) all.push(range);
        if (!first && within?.contains(node)) first = range;
      }
    }
  }
  CSS.highlights.set(NAME, new Highlight(...all));
  if (first) CSS.highlights.set(CURRENT, new Highlight(first));
  return first;
}

export function clear() {
  CSS.highlights.delete(NAME);
  CSS.highlights.delete(CURRENT);
}
