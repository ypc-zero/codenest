import { clsx, type ClassValue } from 'clsx'
import { twMerge } from 'tailwind-merge'

/** 合并组件样式，消除 Tailwind 中重复或互相覆盖的工具类。 */
export function cn(...inputs: ClassValue[]) { return twMerge(clsx(inputs)) }
