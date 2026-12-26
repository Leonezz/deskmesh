'use strict';

const zh = document.documentElement.lang.startsWith('zh');
const say = (en, cn) => zh ? cn : en;
const feedback = document.getElementById('feedback');
let clearFeedback;

function notify(message) {
  clearTimeout(clearFeedback);
  feedback.textContent = message;
  clearFeedback = setTimeout(() => { feedback.textContent = ''; }, 4000);
}

function choose(links, selected) {
  for (const link of links) {
    if (link === selected) link.setAttribute('aria-current', 'true');
    else link.removeAttribute('aria-current');
  }
}

function plainClick(event) {
  return !event.metaKey && !event.ctrlKey && !event.shiftKey && !event.altKey && event.button === 0;
}

// Each view links to the full screenshot even without JavaScript.
const views = document.querySelectorAll('[data-view]');
const screenLink = document.querySelector('.screen');
const screenshot = document.querySelector('.app-shot');
const featureNote = document.getElementById('feature-note');
let requested = screenshot.src;

for (const view of views) {
  view.addEventListener('click', async event => {
    if (!plainClick(event)) return;
    event.preventDefault();
    requested = view.href;
    if (requested === screenshot.src) return;
    const next = new Image();
    next.src = requested;
    try {
      await next.decode();
    } catch {
      if (requested === view.href) notify(say('Image unavailable. Please try again.', '图片暂时无法加载，请重试。'));
      return;
    }
    if (requested !== view.href) return;
    choose(views, view);
    screenshot.alt = view.dataset.alt;
    screenshot.src = view.href;
    screenLink.href = view.href;
    featureNote.textContent = view.dataset.caption;
  });
}

const selectors = [...document.querySelectorAll('[data-panel]')];

function showSnippet(id) {
  const current = selectors.find(link => link.dataset.panel === id);
  if (!current) return false;
  choose(selectors, current);
  for (const link of selectors) {
    document.getElementById(link.dataset.panel).hidden = link !== current;
  }
  return true;
}

for (const link of selectors) {
  link.addEventListener('click', event => {
    if (!plainClick(event)) return;
    event.preventDefault();
    showSnippet(link.dataset.panel);
    history.replaceState(null, '', link.hash);
  });
}

const cliPaths = {
  path: 'deskmesh',
  mac: '/Applications/DeskMesh.app/Contents/MacOS/deskmesh',
  win: 'C:\\Program Files\\DeskMesh\\deskmesh.exe',
  linux: '/usr/bin/deskmesh',
};

const cli = document.getElementById('cli');
const jsonText = document.getElementById('json-text');
function renderConfig() {
  const server = { command: cliPaths[cli.value], args: ['mcp', '--transport', 'stdio'] };
  jsonText.textContent = JSON.stringify({ mcpServers: { deskmesh: server } }, null, 2);
}
cli.addEventListener('change', renderConfig);
renderConfig();

for (const button of document.querySelectorAll('[data-copy]')) {
  button.addEventListener('click', async () => {
    const source = document.getElementById(button.dataset.copy);
    try {
      await navigator.clipboard.writeText(source.textContent.trim());
      notify({
        'setup-text': say('Setup copied. Paste it into your coding agent.', '已复制接入指引，粘贴给编程助手即可。'),
        'check-text': say('First check copied. Paste it into your MCP client.', '已复制验证指令，粘贴给 MCP 客户端即可。'),
        'test-text': say('Test prompt copied. Review the plan before approving it.', '已复制测试指令，请核对计划后再确认。'),
        'json-text': say('MCP configuration copied.', '已复制 MCP 配置。'),
      }[source.id]);
    } catch {
      // Browsers can deny clipboard access even on HTTPS.
      showSnippet(source.closest('.snippet').id);
      source.scrollIntoView({ block: 'center' });
      const selection = window.getSelection();
      const range = document.createRange();
      range.selectNodeContents(source);
      selection.removeAllRanges();
      selection.addRange(range);
      notify(say('Clipboard unavailable. Copy the selected text manually.', '无法访问剪贴板，请手动复制已选中的内容。'));
    }
  });
}

// Each link is also a direct MP4 fallback. A shared URL opens the player silently
// and waits for a gesture before loading the movie.
const films = document.querySelectorAll('a[aria-haspopup="dialog"]');
for (const play of films) {
  const tour = document.getElementById(play.getAttribute('aria-controls'));
  const video = tour.querySelector('video');
  if (!tour.showModal || !video.canPlayType('video/mp4')) continue;

  play.addEventListener('click', event => {
    if (!plainClick(event)) return;
    event.preventDefault();
    tour.showModal();
    video.play().catch(() => { /* Native controls remain available. */ });
  });
  tour.querySelector('button').addEventListener('click', () => tour.close());
  tour.addEventListener('click', event => {
    if (event.target !== tour) return;
    const box = tour.getBoundingClientRect();
    if (event.clientX < box.left || event.clientX > box.right ||
        event.clientY < box.top || event.clientY > box.bottom) tour.close();
  });
  tour.addEventListener('close', () => {
    video.pause();
    if (location.hash === '#' + play.id) {
      history.replaceState(null, '', '#' + (play.closest('section').id || 'main'));
    }
    play.focus({ preventScroll: true });
  });

  function followFilmLink() {
    if (location.hash === '#' + play.id) {
      if (!tour.open) tour.showModal();
    } else if (tour.open) tour.close();
  }
  followFilmLink();
  window.addEventListener('hashchange', followFilmLink);
}

function syncHash() {
  if (!showSnippet(location.hash.slice(1))) showSnippet('setup');
}
syncHash();
window.addEventListener('hashchange', syncHash);

// Keep the latest-release link when offline, rate-limited or on an unsupported build.
const releases = 'https://github.com/Leonezz/deskmesh/releases/download/';
async function resolveInstallers() {
  const suffix = { mac: '-aarch64-apple-darwin.dmg', windows: '-x86_64-pc-windows-msvc.msi', server: '_amd64.deb' };
  try {
    const response = await fetch('https://api.github.com/repos/Leonezz/deskmesh/releases/latest', {
      credentials: 'omit', referrerPolicy: 'no-referrer',
    });
    if (!response.ok) return;
    const data = await response.json();
    const tag = data.tag_name;
    if (data.prerelease || data.draft || !/^v\d+\.\d+\.\d+$/.test(tag)) return;
    for (const link of document.querySelectorAll('[data-os]')) {
      const key = link.dataset.os;
      const name = (key === 'server' ? 'deskmesh_' + tag.slice(1) : 'DeskMesh-' + tag) + suffix[key];
      const url = releases + tag + '/' + name;
      if (data.assets.some(asset => asset.browser_download_url === url && asset.size > 0 && asset.state === 'uploaded')) {
        link.href = url;
        link.title = name;
      }
    }
  } catch {
    // GitHub Releases is always available via the static links in the page.
  }
}

if ('IntersectionObserver' in window) {
  const observer = new IntersectionObserver(entries => {
    if (!entries.some(entry => entry.isIntersecting)) return;
    observer.disconnect();
    resolveInstallers();
  }, { rootMargin: '500px' });
  observer.observe(document.getElementById('downloads'));
} else {
  resolveInstallers();
}
