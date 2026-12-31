<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { Tag } from '@lucide/vue'
import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from '@/components/ui/dialog'
import { loadHistoryRefs } from '@/lib/gitHistory'
import { tagProblem, validObjectId, type TagRequest, type TagTarget } from '@/lib/gitTags'

/** 每次打开创建独立实例，工作台刷新会卸载旧确认，迟到的查询不能写入新弹窗。 */
const props = defineProps<{
  /** 只读查询所属的项目。 */ projectId: string
  /** 进入确认时的工作树版本。 */ expected: string
  /** 入口决定操作类型，删除时不可编辑标签名。 */ target: TagTarget
}>()
const emit = defineEmits<{ close: []; apply: [request: TagRequest] }>()
/** 删除固定原始对象，创建固定历史所选提交或读取一次 HEAD。 */
const tag = props.target.action === 'delete' ? props.target.tag : null
const name = ref(tag?.name ?? '')
const oid = ref(props.target.action === 'create' ? props.target.commit ?? '' : props.target.tag.oid)
const error = ref('')
const problem = computed(() => tag ? '' : tagProblem(name.value))
const nameField = ref<HTMLInputElement>()
const cancel = ref<HTMLButtonElement>()
/** 同一确认在 DOM 更新前也只能消费一次。 */
let consumed = false

onMounted(async () => {
  if (tag || oid.value) return
  try {
    oid.value = (await loadHistoryRefs(props.projectId)).head ?? ''
    if (!validObjectId(oid.value)) error.value = '当前没有可用的提交，请先创建提交。'
  } catch { error.value = '无法读取当前提交，请刷新后重试。' }
})

/** 必须点击确认或在确认按钮上使用键盘，不接受名称输入框的隐式提交。 */
function submit() {
  if (consumed || error.value || problem.value || !validObjectId(oid.value)) return
  consumed = true
  emit('apply', { action: props.target.action, expected: props.expected, name: name.value, oid: oid.value })
}
</script>

<template>
  <Dialog :open="true" @update:open="!$event && emit('close')">
    <DialogContent class="git-tag-dialog sm:max-w-lg" @open-auto-focus.prevent="(nameField ?? cancel)?.focus()"
      @escape-key-down="$event.isComposing && $event.preventDefault()">
      <DialogHeader>
        <DialogTitle><Tag class="ic ic-sm" /> {{ tag ? '删除本地标签' : '创建轻量标签' }}</DialogTitle>
        <DialogDescription>{{ tag ? '其他工作树也将失去这个标签。不会删除远端标签。' : '仅在本地标记此提交，不包含未提交的改动，也不会推送。' }}</DialogDescription>
      </DialogHeader>
      <bdi v-if="tag" class="mono">{{ tag.name }}</bdi>
      <template v-else>
        <label for="tag-name">标签名称</label>
        <input id="tag-name" ref="nameField" v-model="name" class="f-input mono" spellcheck="false" placeholder="例如 v1.0.0" />
        <p v-if="name && problem" role="alert">{{ problem }}</p>
      </template>
      <p v-if="error" role="alert">{{ error }}</p>
      <p v-else>{{ tag?.annotated ? '附注对象' : tag && !tag.commit ? '目标对象' : '目标提交' }} <code>{{ oid || '读取中…' }}</code></p>
      <p v-if="tag?.annotated && tag.commit">目标提交 <code>{{ tag.commit }}</code></p>
      <div class="form-footer">
        <button ref="cancel" type="button" class="btn" @click="emit('close')">取消</button>
        <button type="button" class="btn tag-confirm" :class="tag ? 'danger' : 'primary'"
          :disabled="!!error || !!problem || !validObjectId(oid)" @click="submit">{{ tag ? '确认删除本地标签' : '确认创建' }}</button>
      </div>
    </DialogContent>
  </Dialog>
</template>

<style scoped>
.git-tag-dialog p, .git-tag-dialog bdi { font-size: 12px; overflow-wrap: anywhere; user-select: text; }
.git-tag-dialog [role="alert"] { color: var(--danger-ink); }
.git-tag-dialog code { color: var(--ink-2); }
</style>
