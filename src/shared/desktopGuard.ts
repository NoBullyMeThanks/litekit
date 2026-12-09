export interface DesktopGuardOptions {
  /** 允许窗口自行处理 Ctrl+S（例如桌面贴图窗口保存图片） */
  allowCtrlS?: boolean;
  /** 允许窗口自行处理 Ctrl+滚轮（例如桌面贴图窗口缩放） */
  allowCtrlWheel?: boolean;
}

function isEditableElement(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  if (target.isContentEditable) return true;
  const tag = target.tagName;
  if (tag === 'INPUT' || tag === 'TEXTAREA') {
    const input = target as HTMLInputElement;
    return !input.disabled && !input.readOnly;
  }
  return Boolean(target.closest('input, textarea, [contenteditable="true"]'));
}

function hasTextSelectionInSelectableRegion(target: EventTarget | null): boolean {
  const sel = window.getSelection();
  if (!sel || sel.isCollapsed || !sel.toString().trim()) return false;
  if (target instanceof HTMLElement && target.closest('.select-text')) {
    return true;
  }
  const anchorEl =
    sel.anchorNode instanceof HTMLElement ? sel.anchorNode : sel.anchorNode?.parentElement;
  return Boolean(anchorEl?.closest('.select-text'));
}

let installed = false;

/**
 * 统一屏蔽桌面客户端中不需要的 WebView 浏览器默认行为：
 * 1. 全局禁用浏览器右键菜单（保留输入框及 .select-text 选中文本后的正常复制/粘贴菜单）
 * 2. 拦截 F5 / Ctrl+R / Ctrl+P / Ctrl+S / Ctrl+F / Ctrl+G / F3 / Ctrl+U / Ctrl+缩放 / Alt+方向键
 * 3. 拦截鼠标侧键前进/后退
 * 4. 拦截 Ctrl+滚轮缩放网页 UI
 * 5. 拦截文件拖入窗口导致的整页导航覆盖
 */
export function installDesktopGuard(options: DesktopGuardOptions = {}): void {
  if (installed) return;
  installed = true;

  const { allowCtrlS = false, allowCtrlWheel = false } = options;

  // 1. 禁用非输入区原生右键菜单
  window.addEventListener(
    'contextmenu',
    (e) => {
      if (isEditableElement(e.target) || hasTextSelectionInSelectableRegion(e.target)) {
        return;
      }
      e.preventDefault();
    },
    true,
  );

  // 2. 屏蔽浏览器内置快捷键（刷新、打印、另存为、页内查找、源码、缩放、历史导航）
  window.addEventListener(
    'keydown',
    (e) => {
      const key = e.key.toLowerCase();
      const ctrlOrMeta = e.ctrlKey || e.metaKey;

      // F5 / F3 刷新与查找
      if (e.key === 'F5' || e.key === 'F3') {
        e.preventDefault();
        return;
      }

      // Alt+Left / Alt+Right 浏览器前进/后退
      if (e.altKey && (e.key === 'ArrowLeft' || e.key === 'ArrowRight')) {
        e.preventDefault();
        return;
      }

      if (ctrlOrMeta) {
        if (
          key === 'r' ||
          key === 'p' ||
          key === 'f' ||
          key === 'g' ||
          key === 'u' ||
          key === '+' ||
          key === '=' ||
          key === '-' ||
          key === '0'
        ) {
          e.preventDefault();
          return;
        }
        if (key === 's' && !allowCtrlS) {
          e.preventDefault();
          return;
        }
      }
    },
    false,
  );

  // 3. 屏蔽鼠标侧键（前进 / 后退）
  const blockSideMouseButtons = (e: MouseEvent) => {
    if (e.button === 3 || e.button === 4) {
      e.preventDefault();
    }
  };
  window.addEventListener('mousedown', blockSideMouseButtons, true);
  window.addEventListener('mouseup', blockSideMouseButtons, true);

  // 4. 屏蔽 Ctrl+滚轮 缩放整个 WebView 页面
  if (!allowCtrlWheel) {
    window.addEventListener(
      'wheel',
      (e) => {
        if (e.ctrlKey || e.metaKey) {
          e.preventDefault();
        }
      },
      { passive: false, capture: true },
    );
  }

  // 5. 阻止文件拖拽到窗口时触发浏览器导航覆盖界面
  const preventFileNav = (e: DragEvent) => {
    e.preventDefault();
  };
  window.addEventListener('dragover', preventFileNav, false);
  window.addEventListener('drop', preventFileNav, false);
}
