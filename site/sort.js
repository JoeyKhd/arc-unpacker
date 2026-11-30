// Sorts the results table by the column whose heading button is pressed: numbers by each cell's
// data-v, text by its content; pressing the same heading again reverses the order.
const table = document.getElementById("results");
const body = table.tBodies[0];
const heads = [...table.tHead.rows[0].cells];

heads.forEach((th, col) => {
  th.querySelector("button").addEventListener("click", () => {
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
    heads.forEach((h) => h.setAttribute("aria-sort", h === th ? dir : "none"));
  });
});
