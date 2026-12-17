// Words of the app that say "this computer", as the hosted page says them: there, "here" is a browser.
import type { Overlay } from '../i18n/i18n.ts';

export const webWords: Overlay = {
  en: {
    'sidebar.relayOnlineHint': 'Connected to the relay.',
    'sidebar.relayOfflineHint': 'Not connected to the relay. Trying again.',
    'computers.groupThis': 'Joined with this browser',
    'computers.back': 'Home',
    'computers.onHint': 'This page shows {name}, a computer of your account. Sessions you start here run on {name}.',
    'computers.otherTitle': 'Your computers',
    'computers.otherLead': 'The computers logged in to smurg with your account. Open a workspace to work there from this page.',
    'computers.otherNone': 'None yet. Log in to smurg with the same account on a computer, and it appears here.',
    'computers.footOther': 'your computer',
    'computers.relayOffline': 'This page cannot reach your computers right now.',
    'account.machine': 'This browser',
  },
  'zh-TW': {
    'sidebar.relayOnlineHint': '已連上中繼站。',
    'sidebar.relayOfflineHint': '沒有連上中繼站，正在重試。',
    'computers.groupThis': '用這個瀏覽器加入的',
    'computers.back': '首頁',
    'computers.onHint': '這個頁面顯示的是 {name}，你帳號的一台電腦。在這裡開的 session 會在 {name} 上執行。',
    'computers.otherTitle': '你的電腦',
    'computers.otherLead': '用你的帳號登入 smurg 的電腦。打開工作區，就能從這個頁面在那台電腦上工作。',
    'computers.otherNone': '還沒有。在電腦上用同一個帳號登入 smurg，它就會出現在這裡。',
    'computers.footOther': '你的電腦',
    'computers.relayOffline': '這個頁面目前連不到你的電腦。',
    'account.machine': '這個瀏覽器',
  },
};
