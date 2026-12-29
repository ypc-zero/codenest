<script setup lang="ts">
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { identityScopes, type useGitIdentity } from '@/composables/useGitIdentity'
import { previewGit } from '@/lib/git'

/** 弹窗只呈现当前工作台的身份状态。关闭、重读与保存都由该标签的控制器裁决。 */
const props = defineProps<{ state: ReturnType<typeof useGitIdentity> }>()
const { editing, loading, saving, identity, name, email, error, invalid, canSave, read, save, close } = props.state
</script>

<template>
  <Dialog :open="editing" @update:open="!$event && close()">
    <DialogContent class="identity-dialog sm:max-w-md" :show-close-button="!saving"
      @escape-key-down="($event.isComposing || saving) && $event.preventDefault()">
      <DialogHeader>
        <DialogTitle>提交身份</DialogTitle>
        <DialogDescription>仅修改此仓库的姓名和邮箱。关联工作树共享仓库配置，全局设置保持不变。</DialogDescription>
      </DialogHeader>
      <p v-if="loading" role="status">正在读取提交身份…</p>
      <form v-else class="identity-form" @submit.prevent="save">
        <template v-if="identity">
          <p class="root mono" :title="identity.root">{{ identity.root }}</p>
          <template v-if="identity.author || identity.committer">
            <p v-for="role in ['author', 'committer'] as const" :key="role">
              <strong>{{ role === 'author' ? '实际作者' : '实际提交者' }}</strong>
              {{ (identity[role] ?? identity).name || '未设置' }}（{{ identityScopes[(identity[role] ?? identity).nameScope] }}） ·
              {{ (identity[role] ?? identity).email || '未设置' }}（{{ identityScopes[(identity[role] ?? identity).emailScope] }}）
            </p>
          </template>
          <label>
            <span>姓名 <small>当前来源 · {{ identityScopes[identity.nameScope] }}</small></span>
            <input v-model="name" class="f-input" aria-label="提交姓名" autocomplete="off" spellcheck="false"
              placeholder="你的姓名" :disabled="saving" :readonly="!!identity.warning" @keydown.enter="$event.isComposing && $event.preventDefault()" />
          </label>
          <label>
            <span>邮箱 <small>当前来源 · {{ identityScopes[identity.emailScope] }}</small></span>
            <input v-model="email" class="f-input" aria-label="提交邮箱" autocomplete="off" spellcheck="false"
              inputmode="email" placeholder="name@example.com" :disabled="saving" :readonly="!!identity.warning" @keydown.enter="$event.isComposing && $event.preventDefault()" />
          </label>
          <p v-if="identity.warning && identity.warning !== error" class="identity-note" role="status">{{ identity.warning }}</p>
          <p v-if="invalid && !identity.warning" class="identity-note">{{ invalid }}</p>
          <p v-else-if="!error && !identity.warning">{{ previewGit ? '浏览器演示只读。' : '保存后请核对暂存内容，再手动提交。' }}</p>
        </template>
        <p v-if="error" class="identity-error" role="alert">{{ error }}</p>
        <div class="form-footer">
          <button v-if="error || identity?.warning" type="button" class="btn ghost xs" :disabled="saving" @click="read(true)">重新读取配置</button>
          <button type="button" class="btn" :disabled="saving" @click="close">取消</button>
          <button v-if="identity" type="submit" class="btn primary" :disabled="!canSave">{{ saving ? '正在保存…' : '保存到此仓库' }}</button>
        </div>
      </form>
    </DialogContent>
  </Dialog>
</template>

<style scoped>
/* 真实路径和诊断允许选择复制，长内容在弹窗内滚动，不挤出窗口。 */
.identity-dialog { max-height:calc(100vh - 44px); overflow:auto; }
.identity-form { display:grid; min-width:0; gap:12px; }
.identity-form label { display:grid; gap:5px; min-width:0; font-size:12px; font-weight:550; }
.identity-form input { min-height:32px; font-weight:400; }
.identity-form label span { display:flex; gap:10px; justify-content:space-between; align-items:baseline; }
.identity-form small { font-weight:400; color:var(--ink-2); font-size:11px; }
.identity-form p { margin:0; white-space:pre-wrap; overflow-wrap:anywhere; font-size:12px; line-height:1.55; color:var(--ink-2); user-select:text; }
.identity-form .root { padding-bottom:10px; border-bottom:1px solid var(--line); }
.identity-form .identity-error { color:var(--danger-ink); }
.identity-form .identity-note { color:var(--warn-ink); }
.form-footer { margin-top:2px; display:flex; justify-content:flex-end; gap:7px; }
.form-footer .ghost { margin-right:auto; }
</style>
