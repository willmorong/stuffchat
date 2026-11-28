use crate::auth::AuthUser;
use crate::config::{Config, IceServerConfig, default_ice_servers};
use actix_web::{HttpResponse, web};
use serde::Serialize;

#[derive(Serialize)]
struct CallConfigResponse {
    ice_servers: Vec<IceServerConfig>,
}

pub async fn get_call_config(_auth: AuthUser, cfg: web::Data<Config>) -> HttpResponse {
    let ice_servers = if cfg.ice_servers.is_empty() {
        default_ice_servers()
    } else {
        cfg.ice_servers.clone()
    };
    HttpResponse::Ok().json(CallConfigResponse { ice_servers })
}
