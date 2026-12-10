import { Component, type ErrorInfo, type ReactNode } from "react";

type State = { error: Error | null };

/**
 * 渲染期异常兜底：没有它，任何组件抛错都会让整页白屏。
 * 捕获后显示错误信息与「重试 / 重新加载」，数据在 SQLite 里，重载不丢。
 */
export default class ErrorBoundary extends Component<{ children: ReactNode }, State> {
  state: State = { error: null };

  static getDerivedStateFromError(error: Error): State {
    return { error };
  }

  componentDidCatch(error: Error, info: ErrorInfo) {
    console.error("[ui-error]", error, info.componentStack);
  }

  render() {
    const { error } = this.state;
    if (!error) return this.props.children;

    return (
      <div className="error-page">
        <h1>界面出错了</h1>
        <p className="muted">这个问题已被拦下，视频库数据不受影响（标签、星级、播放记录都在本地数据库里）。</p>
        <pre className="error-detail">{String(error)}</pre>
        <div className="error-actions">
          <button className="btn" onClick={() => this.setState({ error: null })}>
            重试
          </button>
          <button className="btn btn-primary" onClick={() => window.location.reload()}>
            重新加载
          </button>
        </div>
      </div>
    );
  }
}
