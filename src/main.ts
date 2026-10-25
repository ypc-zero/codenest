import { createApp } from 'vue'
import App from './App.vue'
import './style.css'

// 所有页面共享同一个 Vue 应用，桌面功能通过受限的 Tauri 命令调用。
createApp(App).mount('#app')
