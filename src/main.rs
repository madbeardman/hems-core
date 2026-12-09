mod accounting;
mod api;
mod config;
mod costs;
mod demand_accuracy;
mod demand_today;
mod export_calibration;
mod frontend;
mod history;
mod home_assistant;
mod modelling;
mod planner;
mod power_history;
mod salus;
mod solar_forecast;
mod solar_today;
mod weather;

use axum::Router;
use config::Config;
use tokio::net::TcpListener;

use api::AppState;
use home_assistant::HomeAssistantClient;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    dotenvy::dotenv().ok();

    let config = Config::from_env()?;

    let ha = HomeAssistantClient::new(config.ha_url, config.ha_token)?;

    let state = AppState {
        ha,
        collection: api::CollectionConfig::from_env()?,
    };

    let weather_config = weather::Config::from_env().map_err(|error| error.to_string())?;
    let weather_collector = weather_config
        .clone()
        .map(weather::Collector::new)
        .transpose()
        .map_err(|error| error.to_string())?;
    let demand_model = planner::DemandModel::from_env()?;
    let history =
        history::History::open(history::HistoryConfig::from_env().map_err(|e| e.to_string())?)
            .map_err(|error| format!("Unable to open/migrate history database: {error}"))?;
    let calibration_mode = export_calibration::Mode::from_env()?;
    let calibration_state = state.clone();
    let costs = costs::CostsState::from_env(state.ha.clone())?;
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let cost_collector = costs::start(costs.clone(), history.clone(), stop_rx.clone());
    let modelling_settings = modelling::Settings::from_env().map_err(|error| error.to_string())?;
    let accounting_settings = state
        .collection
        .accounting_settings(modelling_settings.hybrid_dc_to_ac());
    let collector = history::start(
        history.clone(),
        state.clone(),
        demand_model,
        accounting_settings,
        weather_collector,
        stop_rx.clone(),
    );
    let (heating, heating_collector) = salus::start(history.clone(), stop_rx.clone());
    let app = Router::new()
        .nest("/api/heating", salus::router(heating))
        .nest(
            "/api/solar-today",
            solar_today::router(history.clone(), state.collection.solar_actual_mapping()),
        )
        .nest(
            "/api/modelling",
            modelling::router(history.clone(), modelling_settings),
        )
        .nest(
            "/api/planner",
            planner::router(history.clone(), demand_model, weather_config),
        )
        .nest(
            "/api/demand-accuracy",
            demand_accuracy::router(history.clone()),
        )
        .nest("/api/demand-today", demand_today::router(history.clone()))
        .nest("/api/accounting", accounting::router(history.clone()))
        .nest(
            "/api/forecasts",
            solar_forecast::router(history.clone(), state.collection.clone()),
        )
        .nest("/api/history", history::router(history))
        .merge(frontend::router())
        .nest("/api", api::router(state).merge(costs::router(costs)));

    let address = format!("{}:{}", config.host, config.port);

    let listener = TcpListener::bind(&address).await?;

    let calibration = export_calibration::start(calibration_mode, calibration_state, stop_rx);

    println!(
        "HEMS-Core v{} listening on http://{}",
        env!("CARGO_PKG_VERSION"),
        address
    );

    axum::serve(listener, app)
        .with_graceful_shutdown(async move {
            shutdown_signal().await;
            let _ = stop_tx.send(true);
        })
        .await?;
    collector.await?;
    cost_collector.await?;
    if let Some(heating_collector) = heating_collector {
        heating_collector.await?;
    }
    if let Some(calibration) = calibration {
        calibration.await?;
    }

    Ok(())
}

async fn shutdown_signal() {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut terminate) => {
                tokio::select! { _ = tokio::signal::ctrl_c() => {}, _ = terminate.recv() => {} }
            }
            Err(_) => {
                let _ = tokio::signal::ctrl_c().await;
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = tokio::signal::ctrl_c().await;
    }
}
