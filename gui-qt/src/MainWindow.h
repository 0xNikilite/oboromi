#pragma once

#include <QFutureWatcher>
#include <QMainWindow>
#include <string>
#include <vector>

class QAction;
class QListWidget;
class QPushButton;

class MainWindow : public QMainWindow {
    Q_OBJECT

public:
    explicit MainWindow(QWidget *parent = nullptr);

private slots:
    void onRunCpuTestsClicked();
    void onRunGpuTestsClicked();
    void onOpenNro();
    void onRunHomebrewDemo();

private:
    void buildMenuBar();
    void buildUi();
    void startRun(QFuture<std::vector<std::string>> future, const QString &message);
    void setRunActive(bool active);

    QListWidget *m_logList = nullptr;
    QPushButton *m_cpuButton = nullptr;
    QPushButton *m_gpuButton = nullptr;
    QPushButton *m_copyButton = nullptr;

    QPushButton *m_nroButton = nullptr;
    QAction *m_openNroAction = nullptr;
    QAction *m_homebrewDemoAction = nullptr;
    QFutureWatcher<std::vector<std::string>> m_runWatcher;
};
