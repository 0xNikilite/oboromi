#include "MainWindow.h"

#include <QDesktopServices>
#include <QFileDialog>
#include <QFileInfo>
#include <QFontDatabase>
#include <QKeySequence>
#include <QFrame>
#include <QHBoxLayout>
#include <QLabel>
#include <QListWidget>
#include <QMenuBar>
#include <QPalette>
#include <QPushButton>
#include <QUrl>
#include <QVBoxLayout>
#include <QWidget>
#include <QtConcurrent/QtConcurrent>

#include "RustBridge.h"
#include "TextureDemo.h"

namespace {

QColor colorForLine(const QString &line, const QPalette &palette) {
    const bool dark = palette.color(QPalette::Base).lightness() < 128;
    if (!line.startsWith("Guest:")) {
        if (line.startsWith("Stopped:"))
            return dark ? QColor(255, 188, 90) : QColor(139, 80, 0);
        if (line.startsWith("Guest returned") || line.startsWith("Guest exited") ||
            line.contains("PASS"))
            return dark ? QColor(90, 230, 120) : QColor(0, 110, 40);
        if (line.contains("FAIL"))
            return dark ? QColor(255, 110, 110) : QColor(175, 20, 20);
    }
    return palette.color(QPalette::Text);
}

}

MainWindow::MainWindow(QWidget *parent) : QMainWindow(parent) {
    setWindowTitle("oboromi");
    resize(1200, 800);

    buildMenuBar();
    buildUi();

    connect(&m_runWatcher, &QFutureWatcher<std::vector<std::string>>::finished, this, [this] {
        delete m_logList->takeItem(m_logList->count() - 1);
        const auto lines = m_runWatcher.result();
        if (!lines.empty() && m_logList->item(0)->text() == QString::fromStdString(lines.front()))
            delete m_logList->takeItem(0);
        for (const auto &line : lines) {
            auto *item = new QListWidgetItem(QString::fromStdString(line));
            item->setForeground(colorForLine(item->text(), m_logList->palette()));
            m_logList->addItem(item);
        }
        m_logList->scrollToBottom();
        setRunActive(false);
    });

    m_logList->addItem("Open an NRO or try Run NRO demo in the File menu.");
}

void MainWindow::buildMenuBar() {
    auto *fileMenu = menuBar()->addMenu("&File");
    m_openNroAction = fileMenu->addAction("&Open NRO...");
    m_openNroAction->setShortcut(QKeySequence::Open);
    connect(m_openNroAction, &QAction::triggered, this, &MainWindow::onOpenNro);
    m_homebrewDemoAction = fileMenu->addAction("Run NRO demo");
    connect(m_homebrewDemoAction, &QAction::triggered, this, &MainWindow::onRunHomebrewDemo);
    fileMenu->addSeparator();
    auto *quitAction = fileMenu->addAction("&Quit");
    quitAction->setMenuRole(QAction::QuitRole);
    connect(quitAction, &QAction::triggered, this, &QWidget::close);

    auto *aboutMenu = menuBar()->addMenu("&About");
    auto *codeAction = aboutMenu->addAction("See the code");
    connect(codeAction, &QAction::triggered, this, [] {
        QDesktopServices::openUrl(QUrl("https://git.eden-emu.dev/Nikilite/oboromi/"));
    });
}

void MainWindow::buildUi() {
    auto *central = new QWidget(this);
    auto *layout = new QVBoxLayout(central);

    auto *heading = new QLabel("oboromi", central);
    auto font = heading->font();
    font.setPointSize(font.pointSize() + 8);
    font.setBold(true);
    heading->setFont(font);
    layout->addWidget(heading);

    auto *separator = new QFrame(central);
    separator->setFrameShape(QFrame::HLine);
    separator->setFrameShadow(QFrame::Sunken);
    layout->addWidget(separator);

    auto *buttons = new QHBoxLayout();
    m_cpuButton = new QPushButton("Run CPU Tests", central);
    m_gpuButton = new QPushButton("Run GPU Tests", central);
    connect(m_cpuButton, &QPushButton::clicked, this, &MainWindow::onRunCpuTestsClicked);
    connect(m_gpuButton, &QPushButton::clicked, this, &MainWindow::onRunGpuTestsClicked);
    auto *textureButton = new QPushButton("Texture demo", central);
    connect(textureButton, &QPushButton::clicked, this, [this] { showTextureDemo(this); });
    m_nroButton = new QPushButton("Open NRO...", central);
    connect(m_nroButton, &QPushButton::clicked, this, &MainWindow::onOpenNro);
    buttons->addWidget(m_nroButton);
    buttons->addWidget(textureButton);
    buttons->addWidget(m_cpuButton);
    buttons->addWidget(m_gpuButton);
    buttons->addStretch();
    layout->addLayout(buttons);

    auto *resultsLabel = new QLabel("Results:", central);
    layout->addWidget(resultsLabel);

    m_logList = new QListWidget(central);
    m_logList->setFont(QFontDatabase::systemFont(QFontDatabase::FixedFont));
    layout->addWidget(m_logList, /*stretch=*/1);

    setCentralWidget(central);
}

void MainWindow::setRunActive(bool active) {
    m_cpuButton->setEnabled(!active);
    m_gpuButton->setEnabled(!active);
    m_nroButton->setEnabled(!active);
    m_openNroAction->setEnabled(!active);
    m_homebrewDemoAction->setEnabled(!active);
}

void MainWindow::startRun(QFuture<std::vector<std::string>> future, const QString &message) {
    setRunActive(true);
    m_logList->clear();
    m_logList->addItem(message);
    m_logList->addItem("Running...");
    m_runWatcher.setFuture(future);
}

void MainWindow::onRunCpuTestsClicked() {
    startRun(QtConcurrent::run(RustBridge::runCpuTests), "A64 tests with rapid");
}

void MainWindow::onRunGpuTestsClicked() {
    startRun(QtConcurrent::run(RustBridge::runGpuTests), "GPU command and shader tests");
}

void MainWindow::onOpenNro() {
    QFileDialog::Options options;
#ifdef Q_OS_LINUX
    options |= QFileDialog::DontUseNativeDialog;
#endif
    const auto path = QFileDialog::getOpenFileName(this, "Open homebrew", {},
                                                   "Homebrew images (*.nro)", nullptr, options);
    if (path.isEmpty()) return;

    auto future = QtConcurrent::run([path = path.toUtf8()] {
        return RustBridge::runHomebrew(path.constData());
    });
    startRun(future, QString("Homebrew: %1").arg(QFileInfo(path).fileName()));
}

void MainWindow::onRunHomebrewDemo() {
    auto future = QtConcurrent::run([] { return RustBridge::runHomebrew(nullptr); });
    startRun(future, "NRO demo");
}
