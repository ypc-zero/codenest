import { fileURLToPath, URL } from 'node:url'
import { configDefaults, defineConfig } from 'vitest/config'
import vue from '@vitejs/plugin-vue'
import tailwindcss from '@tailwindcss/vite'

/** 固定开发端口与 Tauri 的 devUrl 对齐；仅监听本机，避免暴露桌面开发页面。 */
export default defineConfig({
  plugins: [vue(), tailwindcss()],
  resolve: { alias: { '@': fileURLToPath(new URL('./src', import.meta.url)) } },
  // 开发验收可在项目根目录下暂存其他版本的完整源码。只排除根下的副本与交付物，
  // 保留 Vitest 默认规则，避免重复计数或让旧测试误用当前工作区的路径别名。
  test: { exclude: [...configDefaults.exclude, 'tmp/**', 'output/**'] },
  server: { port: 1420, strictPort: true, watch: { ignored: ['**/src-tauri/**', '**/tmp/**'] } },
  clearScreen: false,
})
