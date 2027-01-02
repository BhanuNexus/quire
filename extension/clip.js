// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
import { grabPage, readImage } from './grab.js';

const HOST = 'io.github.bhanunexus.quire';
const VERSION = 1;
const MB = 1024 * 1024;
const MAX_PAGE = 10 * MB;
const MAX_IMAGE = 5 * MB;
const MAX_IMAGES = 40 * MB;
const AT_ONCE = 4;

/** An error whose message is a sentence for the person. */
export class ClipError extends Error {
  constructor(code, message) {
    super(message);
    this.code = code;
  }
}

/** A conversation with Quire: one answer for each question. */
export class Quire {
  #port;
  #waiting = null;
  #closed = null;
  #heard = false;

  static async connect() {
    const quire = new Quire();
    quire.hello = await quire.ask({ type: 'hello', version: VERSION });
    return quire;
  }

  constructor() {
    try {
      this.#port = chrome.runtime.connectNative(HOST);
    } catch (e) {
      throw new ClipError('host_missing', e.message);
    }
    this.#port.onMessage.addListener((m) => {
      this.#heard = true;
      if (m.type === 'error') this.#settle(new ClipError(m.code, m.message));
      else this.#settle(null, m);
    });
    this.#port.onDisconnect.addListener((port) => {
      const why = port.error?.message ?? chrome.runtime.lastError?.message ?? '';
      this.#closed = Quire.#ended(why, this.#heard);
      this.#settle(this.#closed);
    });
  }

  static #ended(why, heard) {
    if (/forbidden/i.test(why)) return new ClipError('not_allowed', why);
    if (/not found|no such native/i.test(why)) return new ClipError('host_missing', why);
    return new ClipError(
      'stopped',
      heard ? 'Quire stopped before it finished. Try again.' : 'Quire could not start. Open Quire, then try again.',
    );
  }

  #settle(error, message) {
    const waiting = this.#waiting;
    this.#waiting = null;
    if (!waiting) {
      // Told between two questions: the next one fails with it.
      this.#closed ??= error ?? null;
      return;
    }
    if (error) waiting.failed(error);
    else waiting.done(message);
  }

  tell(message) {
    if (this.#closed) throw this.#closed;
    this.#port.postMessage(message);
  }

  ask(message) {
    return new Promise((done, failed) => {
      this.#waiting = { done, failed };
      try {
        this.tell(message);
      } catch (e) {
        this.#settle(e);
      }
    });
  }

  close() {
    this.#port.disconnect();
  }
}

async function inPage(tabId, func, args = []) {
  const [frame] = await chrome.scripting.executeScript({ target: { tabId }, func, args });
  return frame?.result;
}

/** What is on the tab now. */
export async function grab(tabId) {
  let page;
  try {
    page = await inPage(tabId, grabPage);
  } catch {
    page = null;
  }
  if (page?.pdf) throw new ClipError('pdf', 'This is a PDF. Download it, then drop the file on Quire to keep it.');
  if (!page || !/^https?:/i.test(page.url)) {
    throw new ClipError('unreadable', 'The browser does not let extensions read this page. Open a normal web page and try again.');
  }
  return page;
}

/** Save `page` from `tabId` in Quire, and what it answered. */
export async function save(quire, tabId, page, { vault, title, selection }) {
  if (new Blob([page.html]).size > MAX_PAGE) {
    throw new ClipError('too_large', 'This page is larger than 10 MB, which is more than Quire can save.');
  }
  const { srcs } = await quire.ask({
    type: 'clip',
    vault,
    url: page.url,
    title,
    html: page.html,
    selection: selection ? page.selection : null,
  });
  await sendImages(quire, tabId, srcs.filter((s) => /^https?:/i.test(s)));
  return quire.ask({ type: 'save' });
}

async function sendImages(quire, tabId, srcs) {
  let room = MAX_IMAGES;
  const next = srcs.values();
  const worker = async () => {
    for (const src of next) {
      if (room <= 0) return;
      const image = await inPage(tabId, readImage, [src, MAX_IMAGE]).catch(() => null);
      if (!image || image.size > room) continue;
      room -= image.size;
      quire.tell({ type: 'image', src, data: image.data });
    }
  };
  await Promise.all(Array.from({ length: AT_ONCE }, worker));
}

/** The vault used last, if Quire still knows it; otherwise the newest. */
export async function preferredVault(vaults) {
  const { vault } = await chrome.storage.local.get('vault');
  return vaults.find((v) => v.id === vault) ?? vaults[0];
}

export const NO_VAULT = 'Quire has no vault yet. Open Quire and choose a folder for your notes, then try again.';
