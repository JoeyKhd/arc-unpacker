// Sorts the results table by the column whose heading button is pressed (numbers by each cell's
// data-v, text by its content; pressing the same heading again reverses the order), filters the
// games by the names the search box matches, numbers the games in view (first column), and opens
// a game's details under its row when its name is pressed. Each game is its own <tbody> (its row
// and its details), so sorting and searching move and hide the two together.
const table = document.getElementById("results-table");
const games = [...table.tBodies];
const heads = [...table.tHead.rows[0].cells];
const renumber = () => {
  let i = 0;
  for (const game of table.tBodies) if (!game.hidden) game.rows[0].cells[0].textContent = String(++i).padStart(2, "0");
};

heads.forEach((th, col) => {
  th.querySelector("button")?.addEventListener("click", () => {
    const dir = th.getAttribute("aria-sort") === "descending" ? "ascending" : "descending";
    const key = (game) => {
      const cell = game.rows[0].cells[col];
      return cell.dataset.v !== undefined ? Number(cell.dataset.v) : cell.textContent.trim().toLowerCase();
    };
    const sorted = [...table.tBodies].sort((a, b) => {
      const x = key(a), y = key(b);
      const order = typeof x === "number" ? x - y : x.localeCompare(y);
      return dir === "ascending" ? order : -order;
    });
    table.tFoot.before(...sorted);
    heads.forEach((h) => h.hasAttribute("aria-sort") && h.setAttribute("aria-sort", h === th ? dir : "none"));
    renumber();
  });
});

// A game's row opens its details under it (several can be open at once, to compare). Its name is
// the button keyboards and screen readers use; a click anywhere on the row does the same, unless
// it ends a text selection (copying a time shouldn't toggle the row).
table.addEventListener("click", (ev) => {
  const row = ev.target.closest("#results-table > tbody > tr:not(.details)");
  if (!row || (getSelection()?.toString() ?? "") !== "") return;
  const open = row.querySelector("button.open");
  const on = open.getAttribute("aria-expanded") !== "true";
  open.setAttribute("aria-expanded", String(on));
  document.getElementById(open.getAttribute("aria-controls")).hidden = !on;
});

// Search: case, spaces and punctuation don't matter ("hollow knight silksong" finds
// "Hollow Knight - Silksong"). The box only shows when this script runs.
const search = document.getElementById("search");
const count = document.getElementById("search-count");
const noMatch = document.getElementById("no-match");
const plain = (s) => s.toLowerCase().normalize("NFKD").replace(/[^\p{L}\p{N}]+/gu, "");
const names = new Map(games.map((game) => [game, plain(game.rows[0].cells[1].textContent)]));
document.getElementById("search-box").hidden = false;

search.addEventListener("input", () => {
  const q = plain(search.value);
  let shown = 0;
  for (const [game, name] of names) {
    game.hidden = q !== "" && !name.includes(q);
    if (!game.hidden) shown++;
  }
  noMatch.hidden = shown > 0;
  renumber();
  count.textContent = q === "" ? count.dataset.idle : `${shown} of ${names.size} repacks`;
});

// The benchmark card's tabs: one comparison in view at a time (arrow keys move between tabs).
const tabs = [...document.querySelectorAll('[role="tab"]')];
const show = (tab) => {
  for (const t of tabs) {
    const on = t === tab;
    t.setAttribute("aria-selected", String(on));
    t.tabIndex = on ? 0 : -1;
    document.getElementById(t.getAttribute("aria-controls")).hidden = !on;
  }
};
tabs.forEach((tab, i) => {
  tab.addEventListener("click", () => show(tab));
  tab.addEventListener("keydown", (ev) => {
    const step = { ArrowRight: 1, ArrowLeft: -1 }[ev.key];
    const to = ev.key === "Home" ? 0 : ev.key === "End" ? tabs.length - 1 : step ? (i + step + tabs.length) % tabs.length : null;
    if (to === null) return;
    ev.preventDefault();
    tabs[to].focus();
    show(tabs[to]);
  });
});
