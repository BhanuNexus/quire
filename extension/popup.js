// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
import { NO_VAULT, ClipError, Quire, grab, preferredVault, save } from './clip.js';

const $ = (id) => document.getElementById(id);
const say = (text) => ($('status').textContent = text);

let quire;
let tab;
let page;
let saved;

function show(id) {
  for (const part of ['form', 'done', 'problem']) $(part).hidden = part !== id;
}

async function start() {
  show(null);
  say('Reading the page…');
  try {
    quire?.close();
    quire = null;
    [tab] = await chrome.tabs.query({ active: true, currentWindow: true });
    page = await grab(tab.id);
    quire = await Quire.connect();
    await fill();
  } catch (e) {
    fail(e, 'This page can’t be saved');
  }
}

async function fill() {
  const { vaults } = quire.hello;
  const vault = await preferredVault(vaults);
  if (!vault) throw new ClipError('no_vault', NO_VAULT);
  $('title').value = page.title;
  $('title').placeholder = 'Title from the page';
  const what = $('form').elements.what;
  for (const choice of what) choice.disabled = choice.value === 'selection' && !page.selection;
  what.value = page.selection ? 'selection' : 'article';
  $('vault').replaceChildren(...vaults.map((v) => new Option(v.name, v.id, false, v.id === vault.id)));
  $('vault-row').hidden = vaults.length < 2;
  say('');
  show('form');
  $('save').focus();
}

async function submit(event) {
  event.preventDefault();
  const form = $('form');
  if ($('save').disabled) return;
  const vault = $('vault').value;
  const title = $('title').value.trim();
  const selection = form.elements.what.value === 'selection';
  $('save').disabled = true;
  say('Saving…');
  try {
    await chrome.storage.local.set({ vault });
    const done = await save(quire, tab.id, page, { vault, title: title && title !== page.title ? title : null, selection });
    saved = { vault, path: done.path };
    finish(done);
  } catch (e) {
    fail(e, 'The page wasn’t saved');
  } finally {
    $('save').disabled = false;
  }
}

function finish({ path, status, images, warnings }) {
  const suggested = status === 'suggested';
  $('done-title').textContent = suggested ? 'Waiting for your review' : 'Saved';
  $('done-path').textContent = suggested ? `Look in the Inbox in Quire for ${path}` : path;
  $('done-images').textContent = images ? `With ${images} ${images === 1 ? 'image' : 'images'}` : '';
  $('warnings').replaceChildren(
    ...warnings.map((text) => Object.assign(document.createElement('li'), { textContent: text })),
  );
  $('open').hidden = suggested;
  say('');
  show('done');
  if (suggested) return;
  $('open').focus();
}

function fail(error, title) {
  const setUp = error.code === 'host_missing' || error.code === 'not_allowed';
  $('problem-title').textContent = setUp ? 'Connect this browser to Quire' : title;
  $('problem-text').textContent = setUp ? 'You do this once:' : error.message;
  $('steps').hidden = !setUp;
  say('');
  show('problem');
  $('retry').focus();
}

async function open() {
  try {
    await quire.ask({ type: 'open', ...saved });
    window.close();
  } catch (e) {
    say(e.message);
  }
}

$('form').addEventListener('submit', submit);
$('open').addEventListener('click', open);
$('retry').addEventListener('click', start);
start();
