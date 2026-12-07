// Expands a `…` when one of its buttons is clicked.
// Each `.el` holds a `<template>` with what it stands in for.
// "expand" reveals one level, "expand all" also expands every `…` revealed.

function expand(el, all) {
  const template = el.querySelector(":scope > template");
  const content = template.content.cloneNode(true);
  if (all) {
    for (const inner of content.querySelectorAll(".el")) {
      expand(inner, true);
    }
  }
  el.replaceWith(content);
}

document.addEventListener("click", (event) => {
  const button = event.target.closest("button.x");
  if (button) {
    expand(button.closest(".el"), button.dataset.all === "1");
  }
});

// Files outside the viewport are not laid out (`content-visibility: auto`),
// so the position of a jump target is only an estimate until the files before it are laid out.
// Keep scrolling to the target until it stops moving.
function jumpTo(id) {
  let target = document.getElementById(id);
  // a file whose units are all reviewed is only shown below the separator, see html.rs
  if (target && target.closest("[hidden]")) {
    target = document.getElementById(`${id}-r`) ?? target;
  }
  if (!target) {
    return;
  }
  let frames = 0;
  let last = null;
  const step = () => {
    target.scrollIntoView({ block: "start" });
    const top = target.getBoundingClientRect().top;
    if (top !== last && frames++ < 30) {
      last = top;
      requestAnimationFrame(step);
    }
  };
  step();
}

document.getElementById("tree").addEventListener("click", (event) => {
  const link = event.target.closest("a[href^='#']");
  if (link) {
    event.preventDefault();
    history.replaceState(null, "", link.hash);
    jumpTo(link.hash.slice(1));
  }
});

// When the repo being viewed is out of view in the left pane's repo list, scroll the pane to
// show it as the first entry, or as near the top as the pane can scroll.
{
  const nav = document.getElementById("tree");
  const active = nav.querySelector("li.repo.active");
  if (active) {
    const pane = nav.getBoundingClientRect();
    const entry = active.getBoundingClientRect();
    if (entry.top < pane.top || entry.bottom > pane.bottom) {
      nav.scrollTop += entry.top - pane.top;
    }
  }
}

if (location.hash) {
  jumpTo(location.hash.slice(1));
}

// Fetches the next page of a list of pull requests and appends it to the list,
// see `more_button` in pages.rs. The button then fetches the page after, or goes away after the last.
document.addEventListener("click", async (event) => {
  const button = event.target.closest("button.load-more");
  if (!button || button.disabled) {
    return;
  }
  button.disabled = true;
  button.textContent = "Loading…";
  try {
    const response = await fetch(button.dataset.url);
    if (!response.ok) {
      throw new Error(await response.text());
    }
    const page = await response.json();
    button.previousElementSibling.insertAdjacentHTML("beforeend", page.html);
    if (!page.next) {
      button.remove();
      return;
    }
    button.dataset.url = page.next;
    button.textContent = "Show more";
  } catch (error) {
    button.textContent = `Failed: ${error.message}. Retry`;
  }
  button.disabled = false;
});

// Marks a unit as reviewed, moving it below the `--- reviewed ---` separator, or back above it.
// Every file is on the page twice, above and below the separator, see html.rs,
// so a unit only moves to the other copy of its file. The server only stores the mark.
const reviewedSection = document.getElementById("reviewed");

function showFile(file) {
  const units = file.querySelectorAll(".units > .unit").length;
  // a file without units to mark is always shown above the separator
  const below = file.parentElement === reviewedSection;
  file.hidden = units === 0 && (below || Number(file.dataset.units) > 0);
}

function moveUnit(unit, reviewed) {
  const from = unit.closest("section.file");
  const parent = reviewed ? reviewedSection : document.getElementById("review");
  const to = parent.querySelector(`:scope > section.file[data-file="${from.dataset.file}"]`);
  const units = to.querySelector(".units");
  const i = Number(unit.dataset.i);
  const next = [...units.children].find((u) => Number(u.dataset.i) > i);
  units.insertBefore(unit, next ?? null);
  unit.querySelector("button.rv").textContent = reviewed ? "Reviewed ✓" : "Mark reviewed";
  showFile(from);
  showFile(to);
  reviewedSection.hidden = !reviewedSection.querySelector(".unit");
  for (const li of document.querySelectorAll(`#tree [data-key="${CSS.escape(unit.dataset.key)}"]`)) {
    li.classList.toggle("reviewed", reviewed);
  }
}

// Moves the units at once, then saves their marks, moving them back if that fails.
async function markUnits(units, reviewed) {
  for (const unit of units) {
    moveUnit(unit, reviewed);
  }
  try {
    const response = await fetch("/reviewed", {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        target: document.getElementById("review").dataset.target,
        units: units.map((unit) => ({ key: unit.dataset.key, hash: unit.dataset.hash })),
        reviewed,
      }),
    });
    if (!response.ok) {
      throw new Error(await response.text());
    }
  } catch (error) {
    for (const unit of units) {
      moveUnit(unit, !reviewed);
    }
    alert(`Failed to save the review mark: ${error.message}`);
  }
}

document.addEventListener("click", (event) => {
  const button = event.target.closest("button.rv");
  if (button) {
    const unit = button.closest(".unit");
    markUnits([unit], !reviewedSection.contains(unit));
  }
});

// Marks every unit of a file still above the separator, from the button in the file's heading.
document.addEventListener("click", (event) => {
  const button = event.target.closest("button.rv-file");
  if (button) {
    const file = button.closest("section.file");
    const units = [...file.querySelectorAll(".units > .unit")];
    if (units.length > 0) {
      markUnits(units, true);
    }
  }
});

// Links in a pull request's description leave rukiew, open them in a new tab.
document.addEventListener("click", (event) => {
  const link = event.target.closest(".description a[href]");
  if (link && !link.getAttribute("href").startsWith("#")) {
    link.target = "_blank";
    link.rel = "noopener";
  }
});

// Reviews, closes or merges a pull request on GitHub, from the feedback box made by `pr_top` in pages.rs.
const actionDone = {
  close: "Closed",
  "request-changes": "Changes requested",
  comment: "Feedback sent",
  approve: "Approved ✓",
  merge: "Merged ✓",
  "update-branch": "Branch updated ✓",
};
const actionConfirm = {
  close: "Close this pull request without merging?",
  merge: "Merge this pull request?",
};

document.addEventListener("click", async (event) => {
  const button = event.target.closest("form.feedback button[data-action]");
  if (!button) {
    return;
  }
  const form = button.closest("form.feedback");
  const textarea = form.querySelector("textarea");
  const outcome = form.querySelector(".outcome");
  const action = button.dataset.action;
  outcome.className = "outcome";
  if ((action === "request-changes" || action === "comment") && !textarea.value.trim()) {
    outcome.textContent = "Write some feedback first";
    outcome.classList.add("failed");
    textarea.focus();
    return;
  }
  if (actionConfirm[action] && !confirm(actionConfirm[action])) {
    return;
  }
  const buttons = form.querySelectorAll("button");
  for (const b of buttons) {
    b.disabled = true;
  }
  outcome.textContent = "Submitting…";
  try {
    const response = await fetch(form.dataset.url, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({ action, feedback: textarea.value, head: form.dataset.head }),
    });
    if (!response.ok) {
      throw new Error(await response.text());
    }
    outcome.textContent = actionDone[action];
    if (action === "update-branch") {
      // only the base branch was merged in, so what was reviewed is still what would be merged:
      // review the new head rather than tell the user new commits were pushed
      const { head } = await response.json();
      form.dataset.head = head;
      button.hidden = true;
      document.dispatchEvent(new CustomEvent("rukiew:head", { detail: head }));
    } else {
      textarea.value = "";
    }
    outcome.classList.add("done");
    if (action === "merge") {
      // nothing more can be done to a merged pull request: shown as a merged one is, see `pr_top`
      const row = document.createElement("div");
      row.className = "merged-row";
      const merged = document.createElement("span");
      merged.className = "merged";
      merged.textContent = "Merged";
      row.append(merged);
      const counts = form.querySelector(".counts");
      if (counts) {
        row.append(counts);
      }
      form.replaceWith(row);
      return;
    }
  } catch (error) {
    outcome.textContent = `Failed: ${error.message}`;
    outcome.classList.add("failed");
  } finally {
    for (const b of buttons) {
      b.disabled = false;
    }
  }
});

// Keeps a pull request's CI checks up to date, see `checks_box` in pages.rs.
// The page is sent before GitHub answers with the checks, they follow at its end, see `checks_data`.
// The checks are always those of the latest commit, which may be newer than the reviewed one:
// then the user is told to refresh. Also shows the feedback box's "Update branch" button while
// the reviewed commit is behind its base branch. Polls faster while a check is running, and not at all
// while the tab is hidden or once the pull request is closed with no check running.
const checksBox = document.getElementById("checks");
if (checksBox) {
  // until the checks at the end of the page arrive
  let state = { open: true, pending: false };
  let timer = null;

  const schedule = () => {
    clearTimeout(timer);
    if (document.hidden || !(state.open || state.pending)) {
      return;
    }
    timer = setTimeout(poll, state.pending ? 15000 : 60000);
  };

  const show = (update) => {
    state = update;
    checksBox.innerHTML = update.html;
    const current = update.head === checksBox.dataset.head;
    document.getElementById("new-commits").hidden = current;
    const updateBranch = document.querySelector("form.feedback button.update");
    if (updateBranch) {
      updateBranch.hidden = !(current && update.canUpdateBranch);
    }
  };

  const poll = async () => {
    try {
      const response = await fetch(checksBox.dataset.url);
      if (response.ok) {
        show(await response.json());
      }
    } catch {
      // offline or rukiew stopped, try again later
    }
    schedule();
  };

  // the branch was updated from the feedback box, the page now reviews its new head
  document.addEventListener("rukiew:head", (event) => {
    checksBox.dataset.head = event.detail;
    poll();
  });

  document.addEventListener("visibilitychange", () => {
    if (document.hidden) {
      clearTimeout(timer);
    } else {
      poll();
    }
  });

  // the end of the page has arrived
  const loaded = () => {
    const data = document.getElementById("checks-data");
    const update = data ? JSON.parse(data.textContent) : { error: "the page ended early" };
    if (update.error) {
      const failure = document.createElement("div");
      failure.className = "failure";
      failure.textContent = `Failed to load the CI checks: ${update.error}`;
      checksBox.replaceChildren(failure);
    } else {
      show(update);
    }
    schedule();
  };
  if (document.readyState === "loading") {
    document.addEventListener("DOMContentLoaded", loaded);
  } else {
    loaded();
  }
}
