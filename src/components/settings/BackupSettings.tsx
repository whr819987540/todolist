import { CloudUploadOutlined, DownloadOutlined, ReloadOutlined, UploadOutlined } from "@ant-design/icons";
import { App as AntApp, Button, Form, Input, Spin, Tag } from "antd";
import { useCallback, useEffect, useState } from "react";
import { api, errMsg } from "../../api";
import { backupDoneText } from "../../dataBackup";
import { useSettings } from "../../settings";
import { unregisteredShortcuts } from "../../shortcuts";
import type { RemoteBackup, SettingsInfo, WebDavConfig, WebDavInfo } from "../../types";
import { fullTime } from "../../utils";
import DataBackupSettings from "./DataBackupSettings";
import { useDataRestore } from "./dataRestore";

type FormValues = WebDavConfig & { password: string };

const formatSize = (n: number | null) =>
  n == null ? "" : n < 1024 ? `${n} B` : n < 1024 * 1024 ? `${(n / 1024).toFixed(1)} KB` : `${(n / 1024 / 1024).toFixed(1)} MB`;

/**
 * 设置里的「备份与恢复」：待办数据（手动备份到本地、从本地恢复、自动备份，见 DataBackupSettings），
 * 设置（备份到本地 zip、从本地 zip 恢复），WebDAV 服务器，以及 WebDAV 上的两种备份（备份上去、从那里恢复）
 */
export default function BackupSettings() {
  const { message, modal } = AntApp.useApp();
  const { setInfo } = useSettings();
  const confirmDataRestore = useDataRestore();
  const [form] = Form.useForm<FormValues>();
  const [saved, setSaved] = useState<WebDavInfo | null>(null);
  const [values, setValues] = useState<FormValues | null>(null);
  const [busy, setBusy] = useState<"test" | "save" | "backup" | "data" | "file" | "pick" | null>(null);
  const [backups, setBackups] = useState<RemoteBackup[] | null>(null);
  const [listing, setListing] = useState(false);
  const [listError, setListError] = useState("");

  const refreshList = useCallback(async () => {
    setListing(true);
    setListError("");
    try {
      setBackups(await api.listWebdavBackups());
    } catch (e) {
      setListError(errMsg(e));
    } finally {
      setListing(false);
    }
  }, []);

  const applySaved = useCallback(
    (info: WebDavInfo) => {
      const v = { ...info.config, password: "" };
      setSaved(info);
      form.setFieldsValue(v);
      setValues(v);
    },
    [form],
  );

  useEffect(() => {
    api
      .getWebdav()
      .then((info) => {
        applySaved(info);
        if (info.config.url) refreshList();
      })
      .catch((e) => message.error(errMsg(e)));
  }, [applySaved, refreshList, message]);

  const configOf = (v: FormValues): WebDavConfig => ({ url: v.url ?? "", username: v.username ?? "", dir: v.dir ?? "" });
  const dirty =
    !!saved &&
    !!values &&
    ((values.url ?? "").trim() !== saved.config.url ||
      (values.username ?? "").trim() !== saved.config.username ||
      (values.dir ?? "").trim() !== saved.config.dir ||
      !!values.password);

  const run = async (kind: NonNullable<typeof busy>, fn: () => Promise<void>) => {
    setBusy(kind);
    try {
      await fn();
    } catch (e) {
      message.error(errMsg(e));
    } finally {
      setBusy(null);
    }
  };

  /** 保存界面上的配置；没改过就什么都不做 */
  const save = async () => {
    if (!dirty || !values) return;
    const info = await api.saveWebdav(configOf(values), values.password || null);
    applySaved(info);
    return info;
  };

  const onTest = () =>
    run("test", async () => {
      if (!values) return;
      message.success(await api.testWebdav(configOf(values), values.password || null));
    });

  const onSave = () =>
    run("save", async () => {
      const info = await save();
      message.success("WebDAV 设置已保存");
      if (info?.config.url) refreshList();
      else setBackups(null);
    });

  const onBackup = () =>
    run("backup", async () => {
      await save();
      const name = await api.backupToWebdav();
      message.success(`已备份设置到 WebDAV：${name}`);
      refreshList();
    });

  const onBackupData = () =>
    run("data", async () => {
      await save();
      message.success(backupDoneText(await api.backupDataToWebdav(), "webdav"));
      refreshList();
    });

  const onBackupFile = () =>
    run("file", async () => {
      const path = await api.backupToFile();
      if (path) message.success(`已备份设置到 ${path}`);
    });

  // 恢复的设置里的全局快捷键（显示 / 隐藏主窗口、快速记录）注册不上时提示
  const restored = (info: SettingsInfo) => {
    setInfo(info);
    const busy = unregisteredShortcuts(info);
    if (busy.length)
      message.warning(`设置已恢复，但全局快捷键 ${busy.join("、")} 被其他程序占用，请在「快捷键」里换一个`);
    else message.success("设置已恢复");
  };

  const confirmRestore = (what: string, doRestore: () => Promise<SettingsInfo>) =>
    modal.confirm({
      title: "恢复设置？",
      content: `将用${what}覆盖当前的设置（快捷键、字号、自动备份等），待办数据不受影响。`,
      okText: "恢复",
      cancelText: "取消",
      onOk: async () => {
        try {
          restored(await doRestore());
        } catch (e) {
          message.error(errMsg(e));
        }
      },
    });

  const onRestoreFile = () =>
    run("pick", async () => {
      const path = await api.pickBackupFile();
      if (!path) return;
      const name = path.slice(path.lastIndexOf("\\") + 1);
      confirmRestore(`本地文件「${name}」`, () => api.restoreFromFile(path));
    });

  const restoreRemote = (b: RemoteBackup) =>
    b.kind === "data"
      ? confirmDataRestore({ time: b.time }, () => api.restoreDataFromWebdav(b.name)).catch((e) => message.error(errMsg(e)))
      : confirmRestore(` ${fullTime(b.time)} 的设置备份`, () => api.restoreFromWebdav(b.name));

  const configured = !!saved?.config.url;

  let list: React.ReactNode;
  if (!configured) list = <div className="backup-empty muted">填写并保存 WebDAV 服务器后，这里会列出服务器上的备份</div>;
  else if (listError)
    list = (
      <div className="backup-empty error-text">
        {listError}
        <Button type="link" size="small" onClick={refreshList}>
          重试
        </Button>
      </div>
    );
  else if (!backups) list = <div className="backup-empty"><Spin size="small" /></div>;
  else if (!backups.length) list = <div className="backup-empty muted">服务器上还没有备份</div>;
  else
    list = (
      <div className="backup-list">
        {backups.map((b) => (
          <div className="backup-item" key={b.name}>
            <Tag className="backup-kind" color={b.kind === "data" ? "blue" : undefined}>
              {b.kind === "data" ? "数据" : "设置"}
            </Tag>
            <div className="backup-info">
              <div className="backup-time">{fullTime(b.time)}</div>
              <div className="backup-name muted" title={b.name}>
                {b.name}
                {b.size != null && <span className="sep">·</span>}
                {formatSize(b.size)}
              </div>
            </div>
            <Button size="small" onClick={() => restoreRemote(b)}>
              恢复
            </Button>
          </div>
        ))}
      </div>
    );

  return (
    <>
      <DataBackupSettings webdavConfigured={configured} />

      <div className="setting-group">设置</div>
      <div className="setting-desc">
        只含快捷键、字号、自动备份等设置（.settings.json），不含待办数据和密码；默认存在数据目录里，本地和 WebDAV 上的备份文件通用。
      </div>
      <div className="backup-bar">
        <Button icon={<DownloadOutlined />} loading={busy === "file"} onClick={onBackupFile}>
          备份设置到本地…
        </Button>
        <Button icon={<UploadOutlined />} loading={busy === "pick"} onClick={onRestoreFile}>
          从本地文件恢复设置…
        </Button>
      </div>

      <div className="setting-group">WebDAV 服务器</div>
      <div className="setting-desc">
        坚果云地址为 https://dav.jianguoyun.com/dav/，密码填「第三方应用管理」里生成的应用密码；远程目录不存在时自动创建。
      </div>
      <Form
        form={form}
        className="webdav-form"
        labelCol={{ flex: "82px" }}
        autoComplete="off"
        onValuesChange={(_, all) => setValues(all)}
      >
        <Form.Item label="服务器地址" name="url" className="webdav-wide">
          <Input placeholder="https://dav.jianguoyun.com/dav/" />
        </Form.Item>
        <Form.Item label="用户名" name="username">
          <Input placeholder="坚果云为登录邮箱" />
        </Form.Item>
        <Form.Item label="密码" name="password" labelCol={{ flex: "none" }}>
          <Input.Password
            autoComplete="new-password"
            placeholder={saved?.hasPassword ? "已保存，不修改请留空" : "密码或应用密码"}
          />
        </Form.Item>
        <Form.Item label="远程目录" name="dir">
          <Input placeholder="TodoList" />
        </Form.Item>
        <div className="webdav-actions">
          <Button loading={busy === "test"} disabled={!values?.url?.trim()} onClick={onTest}>
            测试连接
          </Button>
          <Button type="primary" loading={busy === "save"} disabled={!dirty} onClick={onSave}>
            保存
          </Button>
        </div>
      </Form>

      <div className="setting-group backup-head">
        <span>WebDAV 上的备份</span>
        <Button
          type="text"
          size="small"
          icon={<ReloadOutlined />}
          loading={listing}
          disabled={!configured}
          onClick={refreshList}
        >
          刷新
        </Button>
      </div>
      <div className="backup-bar">
        <Button
          type="primary"
          icon={<CloudUploadOutlined />}
          loading={busy === "data"}
          disabled={!values?.url?.trim()}
          onClick={onBackupData}
        >
          {busy === "data" ? "正在备份数据…" : "备份数据到 WebDAV"}
        </Button>
        <Button
          icon={<CloudUploadOutlined />}
          loading={busy === "backup"}
          disabled={!values?.url?.trim()}
          onClick={onBackup}
        >
          备份设置到 WebDAV
        </Button>
      </div>
      {list}
    </>
  );
}
