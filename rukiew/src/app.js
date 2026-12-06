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
  const target = document.getElementById(id);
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

if (location.hash) {
  jumpTo(location.hash.slice(1));
}

// Shows the rest of a list cut short by `list` in pages.rs.
document.addEventListener("click", (event) => {
  const button = event.target.closest("button.show-more");
  if (button) {
    button.previousElementSibling.querySelector(".more").hidden = false;
    button.remove();
  }
});
