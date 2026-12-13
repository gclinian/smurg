// smurg.ai: the two things the page does when scripts run. Without them every download is still listed.
//  1. The first button offers the file for the visitor's system, and the one line is the one for that system
//     (the buttons, their notes and both lines are all in the page, hidden; this shows the ones that fit).
//  2. Each command gets a Copy button.
//  3. The picture that moves gets a button that stops it and starts it again.
// The page's policy requires Trusted Types and allows none, so nothing here writes HTML: only text and attributes.
(function () {
  'use strict';

  // 'darwin-arm64', 'darwin-x64', 'linux-x64', 'linux-arm64', 'windows', 'mobile', or 'any' when unknown.
  function guessSystem() {
    var ua = navigator.userAgent || '';
    var touchMac = /Macintosh/.test(ua) && navigator.maxTouchPoints > 1; // an iPad that says it is a Mac
    if (/Android|iPhone|iPad|iPod|Mobile/i.test(ua) || touchMac) return 'mobile';
    if (/Windows/i.test(ua)) return 'windows';
    // A Mac does not say which chip it has (see refine below): most Macs in use have Apple silicon.
    if (/Macintosh|Mac OS X/i.test(ua)) return 'darwin-arm64';
    if (/CrOS/i.test(ua)) return 'any';
    if (/Linux|X11/i.test(ua)) return /aarch64|arm64|armv8/i.test(ua) ? 'linux-arm64' : 'linux-x64';
    return 'any';
  }

  function show(system) {
    var groups = ['get', 'get-note', 'cli-cmd', 'cli-note'].map(function (id) {
      return document.getElementById(id);
    });
    for (var g = 0; g < groups.length; g++) {
      var group = groups[g];
      if (!group) continue;
      var options = group.querySelectorAll('[data-for]');
      var has = false;
      for (var i = 0; i < options.length; i++) {
        if (options[i].getAttribute('data-for') === system) has = true;
      }
      // A system with nothing of its own in a group keeps the plain one (a phone has a note and no button;
      // only Windows has an install line of its own).
      var want = has ? system : 'any';
      for (var j = 0; j < options.length; j++) {
        options[j].hidden = options[j].getAttribute('data-for') !== want;
      }
    }
  }

  var system = guessSystem();
  show(system);

  // Chromium browsers can say which chip a Mac or a Linux computer has.
  var data = navigator.userAgentData;
  if (data && data.getHighEntropyValues && (system.indexOf('darwin') === 0 || system.indexOf('linux') === 0)) {
    data
      .getHighEntropyValues(['architecture'])
      .then(function (values) {
        var os = system.split('-')[0];
        if (values.architecture === 'x86') show(os + '-x64');
        if (values.architecture === 'arm') show(os + '-arm64');
      })
      .catch(function () {});
  }

  var words = document.body;
  var copyWord = words.getAttribute('data-copy');
  var copiedWord = words.getAttribute('data-copied');
  if (copyWord && copiedWord && navigator.clipboard && navigator.clipboard.writeText) {
    var commands = document.querySelectorAll('.cmd');
    for (var c = 0; c < commands.length; c++) addCopy(commands[c]);
  }

  // The diagram plays by itself in a loop: a visitor can stop it.
  var together = document.getElementById('together');
  var pauseWord = words.getAttribute('data-pause');
  var playWord = words.getAttribute('data-play');
  var still = window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches;
  if (together && pauseWord && playWord && !still) {
    var box = together.querySelector('.dg-box');
    if (box) {
      var toggle = document.createElement('button');
      toggle.type = 'button';
      toggle.className = 'dg-pause';
      toggle.textContent = pauseWord;
      toggle.setAttribute('aria-pressed', 'false');
      toggle.addEventListener('click', function () {
        var paused = together.classList.toggle('is-paused');
        toggle.textContent = paused ? playWord : pauseWord;
        toggle.setAttribute('aria-pressed', paused ? 'true' : 'false');
      });
      box.insertBefore(toggle, box.firstChild);
    }
  }

  function addCopy(box) {
    var code = box.querySelector('code');
    if (!code) return;
    var button = document.createElement('button');
    button.type = 'button';
    button.className = 'copy';
    button.textContent = copyWord;
    button.addEventListener('click', function () {
      navigator.clipboard.writeText(code.textContent || '').then(
        function () {
          button.textContent = copiedWord;
          setTimeout(function () {
            button.textContent = copyWord;
          }, 1600);
        },
        function () {
          // The clipboard refused: select the command so that Ctrl/Cmd+C copies it.
          var range = document.createRange();
          range.selectNodeContents(code);
          var selection = window.getSelection();
          if (selection) {
            selection.removeAllRanges();
            selection.addRange(range);
          }
        },
      );
    });
    box.appendChild(button);
  }
})();
