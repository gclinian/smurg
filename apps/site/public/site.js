// smurg.ai: the two things the page does when scripts run. Without them nothing is missing.
//  1. Each command gets a Copy button.
//  2. The picture that moves gets a button that stops it and starts it again.
// The page's policy requires Trusted Types and allows none, so nothing here writes HTML: only text and attributes.
(function () {
  'use strict';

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
