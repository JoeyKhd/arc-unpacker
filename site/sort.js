// Sorts the results table by the column whose heading button is pressed (numbers by each cell's
// data-v, text by its content; pressing the same heading again reverses the order), filters its
// rows by the game names the search box matches, and numbers the rows in view (first column).
const table = document.getElementById("results-table");
const body = table.tBodies[0];
const heads = [...table.tHead.rows[0].cells];
const renumber = () => {
  let i = 0;
  for (const row of body.rows) if (!row.hidden) row.cells[0].textContent = String(++i).padStart(2, "0");
};

heads.forEach((th, col) => {
  th.querySelector("button")?.addEventListener("click", () => {
    const dir = th.getAttribute("aria-sort") === "descending" ? "ascending" : "descending";
    const key = (row) => {
      const cell = row.cells[col];
      return cell.dataset.v !== undefined ? Number(cell.dataset.v) : cell.textContent.trim().toLowerCase();
    };
    const rows = [...body.rows].sort((a, b) => {
      const x = key(a), y = key(b);
      const order = typeof x === "number" ? x - y : x.localeCompare(y);
      return dir === "ascending" ? order : -order;
    });
    body.append(...rows);
    heads.forEach((h) => h.hasAttribute("aria-sort") && h.setAttribute("aria-sort", h === th ? dir : "none"));
    renumber();
  });
});

// Search: case, spaces and punctuation don't matter ("hollow knight silksong" finds
// "Hollow Knight - Silksong"). The box only shows when this script runs.
const search = document.getElementById("search");
const count = document.getElementById("search-count");
const noMatch = document.getElementById("no-match");
const plain = (s) => s.toLowerCase().normalize("NFKD").replace(/[^\p{L}\p{N}]+/gu, "");
const names = new Map([...body.rows].map((row) => [row, plain(row.cells[1].textContent)]));
document.getElementById("search-box").hidden = false;

search.addEventListener("input", () => {
  const q = plain(search.value);
  let shown = 0;
  for (const [row, name] of names) {
    row.hidden = q !== "" && !name.includes(q);
    if (!row.hidden) shown++;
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
