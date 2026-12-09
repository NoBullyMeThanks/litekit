import { useEffect, useState } from 'react';
import { invoke } from '@tauri-apps/api/core';
import { Node } from '@tiptap/core';
import { NodeViewWrapper, ReactNodeViewRenderer, type NodeViewProps } from '@tiptap/react';

function NoteImageView({ node, selected }: NodeViewProps) {
  const { imageId, mime } = node.attrs as { imageId: number; mime: string };
  const [file, setFile] = useState<{ id: number; url: string | null } | null>(null);

  useEffect(() => {
    let active = true;
    let objectUrl: string | undefined;
    invoke<ArrayBuffer>('note_read_image', { imageId })
      .then((bytes) => {
        if (active) {
          objectUrl = URL.createObjectURL(new Blob([bytes], { type: mime }));
          setFile({ id: imageId, url: objectUrl });
        }
      })
      .catch(() => {
        if (active) setFile({ id: imageId, url: null });
      });
    return () => {
      active = false;
      if (objectUrl) URL.revokeObjectURL(objectUrl);
    };
  }, [imageId, mime]);

  const current = file?.id === imageId ? file : null;
  return (
    <NodeViewWrapper as="figure" className={selected ? 'note-image is-selected' : 'note-image'}>
      {current?.url ? (
        <img src={current.url} alt="便签图片" draggable={false} />
      ) : (
        <span className="note-image-status">{current ? '图片无法读取' : '正在读取图片…'}</span>
      )}
    </NodeViewWrapper>
  );
}

export const NoteImage = Node.create({
  name: 'noteImage',
  group: 'block',
  atom: true,
  addAttributes() {
    return { imageId: { default: null }, mime: { default: null } };
  },
  renderHTML() {
    // 粘贴外部内容时，图片通过本地附件导入。
    return ['figure', '图片'];
  },
  addNodeView() {
    return ReactNodeViewRenderer(NoteImageView);
  },
});
