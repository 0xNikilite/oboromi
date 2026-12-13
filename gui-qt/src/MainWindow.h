#pragma once

#include "Library.h"
#include <QFutureWatcher>
#include <QFileSystemWatcher>
#include <QMainWindow>
#include <string>
#include <vector>

class LogConsole;
class QDialog;
class QLabel;
class QLineEdit;
class QListWidget;
class QPushButton;
class QStackedWidget;
class QTreeWidget;

class MainWindow : public QMainWindow {
    Q_OBJECT

public:
    explicit MainWindow(QWidget *parent = nullptr);

private:
    QWidget *buildLibrary();
    QWidget *buildWelcome();
    QWidget *buildTools();
    QDialog *buildSettings();
    void chooseFolder();
    void scan();
    void populate();
    void showDetails();
    void launch(const Title &title);
    void open(bool directory);
    void startRun(QFuture<std::vector<std::string>> future, const QString &message);
    void setRunActive(bool active);
    void onRunCpuTestsClicked();
    void onRunGpuTestsClicked();

    LogConsole *console;
    QFileSystemWatcher watcher;
    QStackedWidget *pages;
    QTreeWidget *list;
    QWidget *welcome;
    QWidget *panel;
    QLineEdit *search;
    QLabel *status;
    QLineEdit *folder;
    QLabel *cover;
    QLabel *name;
    QLabel *version;
    QPushButton *run;
    QPushButton *romfs;
    QPushButton *refresh;
    QList<Title> titles;
    QFutureWatcher<LibraryScan> scanner;
    bool rescan = false;
    QString selection;

    QListWidget *m_logList = nullptr;
    QPushButton *m_cpuButton = nullptr;
    QPushButton *m_gpuButton = nullptr;
    QPushButton *m_copyButton = nullptr;
    QFutureWatcher<std::vector<std::string>> m_runWatcher;
};
