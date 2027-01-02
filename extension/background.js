// SPDX-FileCopyrightText: 2026 The Quire contributors
// SPDX-License-Identifier: AGPL-3.0-or-later
import { ClipError, NO_VAULT, Quire, grab, preferredVault, save } from './clip.js';

const TITLE = 'Save to Quire';
const GOOD = '#1f803a';
const BAD = '#c43a35';

chrome.runtime.onInstalled.addListener(() => {
  chrome.contextMenus.removeAll(() => {
    const documentUrlPatterns = ['http://*/*', 'https://*/*'];
    chrome.contextMenus.create({ id: 'selection', title: 'Save selection to Quire', contexts: ['selection'], documentUrlPatterns });
    chrome.contextMenus.create({ id: 'page', title: 'Save page to Quire', contexts: ['page'], documentUrlPatterns });
  });
});

chrome.contextMenus.onClicked.addListener(async (item, tab) => {
  let quire;
  mark(tab.id, '…', GOOD, 'Saving to Quire');
  try {
    const page = await grab(tab.id);
    quire = await Quire.connect();
    const vault = await preferredVault(quire.hello.vaults);
    if (!vault) throw new ClipError('no_vault', NO_VAULT);
    const done = await save(quire, tab.id, page, { vault: vault.id, title: null, selection: item.menuItemId === 'selection' });
    mark(tab.id, '✓', GOOD, done.status === 'suggested' ? 'Waiting for you in the Inbox in Quire' : `Saved in ${vault.name}: ${done.path}`);
    setTimeout(() => mark(tab.id, '', GOOD, TITLE), 4000);
  } catch (e) {
    const setUp = e.code === 'host_missing' || e.code === 'not_allowed';
    mark(tab.id, '!', BAD, setUp ? 'Not connected to Quire. Click to see how.' : `Not saved. ${e.message}`);
  } finally {
    quire?.close();
  }
});

// The tab can be closed meanwhile.
function mark(tabId, text, color, title) {
  const quietly = (p) => p?.catch(() => {});
  quietly(chrome.action.setBadgeText({ tabId, text }));
  quietly(chrome.action.setBadgeBackgroundColor({ tabId, color }));
  quietly(chrome.action.setBadgeTextColor?.({ tabId, color: '#ffffff' }));
  quietly(chrome.action.setTitle({ tabId, title }));
}
