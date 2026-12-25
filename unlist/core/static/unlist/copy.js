// SPDX-License-Identifier: AGPL-3.0-or-later
// Copyright (C) 2026 The Unlist contributors
//
// Unlist's only script: "Copy" buttons for people who write from a webmail page. Everything
// works without it. It selects and copies by hand, because the browser's clipboard interface
// is missing on plain http, which is how most households reach Unlist.
for (const row of document.querySelectorAll('.copies')) row.hidden = false;
for (const button of document.querySelectorAll('button[data-copy]')) {
  const source = document.getElementById(button.dataset.copy);
  if (!source) continue;
  const label = button.textContent;
  button.addEventListener('click', () => {
    getSelection().selectAllChildren(source);
    button.textContent = document.execCommand('copy') ? button.dataset.done : button.dataset.select;
    setTimeout(() => { button.textContent = label; }, 2500);
  });
}
