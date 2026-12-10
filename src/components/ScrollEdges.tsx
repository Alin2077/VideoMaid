import { useEffect, useState, type RefObject } from "react";

/** 离边缘这么近就算「已经到顶 / 到底」，浮动按钮随之消失。 */
const EDGE = 12;

/**
 * 列表的「回到顶部 / 滚到底部」浮动圆钮。
 *
 * 滚动条按用户要求隐藏了，长列表里就得有别的办法一步到底，所以在还能往一个方向滚时，
 * 那个方向的边缘浮出一个圆钮。按钮浮在列表之上（由调用方保证外层是 position: relative）。
 *
 * `target` 是真正的滚动容器；除了监听 scroll，还观察它和它的内容高度——
 * 虚拟列表的内容高度变化不会触发容器自身的 resize，只靠 ResizeObserver 会漏掉。
 */
export default function ScrollEdges({ target }: { target: RefObject<HTMLElement | null> }) {
  const [atTop, setAtTop] = useState(false);
  const [atBottom, setAtBottom] = useState(false);

  useEffect(() => {
    const el = target.current;
    if (!el) return;
    const update = () => {
      const max = el.scrollHeight - el.clientHeight;
      setAtTop(el.scrollTop > EDGE);
      setAtBottom(max - el.scrollTop > EDGE);
    };
    update();
    el.addEventListener("scroll", update, { passive: true });
    const ro = new ResizeObserver(update);
    ro.observe(el);
    if (el.firstElementChild) ro.observe(el.firstElementChild);
    return () => {
      el.removeEventListener("scroll", update);
      ro.disconnect();
    };
  }, [target]);

  const jump = (top: boolean) => {
    const el = target.current;
    if (!el) return;
    el.scrollTo({ top: top ? 0 : el.scrollHeight, behavior: "smooth" });
  };

  return (
    <>
      {atTop && (
        <button
          className="btn btn-round scroll-edge up"
          onClick={() => jump(true)}
          title="回到顶部"
          aria-label="回到顶部"
        >
          ▲
        </button>
      )}
      {atBottom && (
        <button
          className="btn btn-round scroll-edge down"
          onClick={() => jump(false)}
          title="滚到底部"
          aria-label="滚到底部"
        >
          ▼
        </button>
      )}
    </>
  );
}
