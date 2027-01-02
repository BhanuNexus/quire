// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
// Both functions run inside the page: the browser copies their source there,
// so they can use nothing from outside their own body.

/** The page as it is on screen, without what a note never needs. */
export function grabPage() {
  if (document.contentType === 'application/pdf' || document.querySelector('embed[type="application/pdf"]')) {
    return { pdf: true };
  }
  const DROP = 'script,style,noscript,iframe,frame,object,embed,template,link[rel~="stylesheet"],input,button,select,textarea';
  const absolute = (value) => {
    try {
      return new URL(value, document.baseURI).href;
    } catch {
      return null;
    }
  };
  const isPicture = (value) => value && !/^data:image\/(gif|svg)/i.test(value);

  // `shown` holds the pictures of the live page in the same order as in the copy.
  const clean = (root, shown) => {
    root.querySelectorAll('img').forEach((img, i) => {
      const lazy = img.getAttribute('data-src') || img.getAttribute('data-original');
      const src = [shown[i]?.currentSrc, lazy, img.getAttribute('src')].find(isPicture) || img.getAttribute('src');
      for (const name of ['srcset', 'sizes', 'data-src', 'data-srcset', 'data-original']) img.removeAttribute(name);
      const url = src && absolute(src);
      if (url) img.setAttribute('src', url);
      else img.remove();
    });
    root.querySelectorAll('a[href]').forEach((a) => {
      const url = absolute(a.getAttribute('href'));
      if (url) a.setAttribute('href', url);
    });
    root.querySelectorAll('source[srcset]').forEach((s) => s.remove());
    root.querySelectorAll(DROP).forEach((e) => e.remove());
    const comments = document.createTreeWalker(root, NodeFilter.SHOW_COMMENT);
    const found = [];
    while (comments.nextNode()) found.push(comments.currentNode);
    found.forEach((c) => c.remove());
    return root;
  };

  const page = document.documentElement.cloneNode(true);
  clean(page, [...document.images]);

  let selection = null;
  const chosen = window.getSelection();
  if (chosen && !chosen.isCollapsed) {
    const box = document.createElement('div');
    const shown = [];
    for (let i = 0; i < chosen.rangeCount; i++) {
      const range = chosen.getRangeAt(i);
      shown.push(...[...document.images].filter((img) => range.intersectsNode(img)));
      const part = document.createElement('div');
      part.append(range.cloneContents());
      box.append(part);
    }
    clean(box, shown);
    if (box.textContent.trim() || box.querySelector('img')) selection = box.innerHTML;
  }

  return {
    url: location.href,
    title: document.title.trim(),
    html: `<!DOCTYPE html>${page.outerHTML}`,
    selection,
  };
}

/** One picture as base64, or null when the page itself may not read it. */
export async function readImage(src, limit) {
  try {
    const answer = await fetch(src, { credentials: 'same-origin', signal: AbortSignal.timeout(10_000) });
    if (!answer.ok || Number(answer.headers.get('content-length')) > limit) return null;
    const blob = await answer.blob();
    if (!blob.size || blob.size > limit) return null;
    const data = await new Promise((done, failed) => {
      const reader = new FileReader();
      reader.onload = () => done(reader.result);
      reader.onerror = failed;
      reader.readAsDataURL(blob);
    });
    return { data: data.slice(data.indexOf(',') + 1), size: blob.size };
  } catch {
    return null;
  }
}
