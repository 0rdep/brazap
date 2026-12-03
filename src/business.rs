//! A WhatsApp Business contact's public profile (description, category, address, hours,
//! email and websites) and the first page of its catalog, for its chat details.
//! Kept a day in the asset cache, so it shows offline and is not asked for on every open.
use std::time::Duration;

use anyhow::{Result, ensure};
use whatsapp_rust::{
    Client, Jid,
    features::{BusinessHourMode, CatalogOptions, DayOfWeek},
};

use crate::{
    model::{BusinessHours, BusinessProduct, BusinessProfile},
    service::Service,
};

const CACHE_SECONDS: i64 = 24 * 3600;
/// Retry soon after a failed lookup, keeping what was shown.
const RETRY_SECONDS: i64 = 300;
const PRODUCTS: u32 = 12;

pub(crate) fn cache_key(chat: &str) -> String {
    format!("business:{chat}")
}

impl Service {
    /// The business profile of a private chat's contact; `None` when it is not a business.
    pub async fn business_profile(&self, chat: String) -> Result<Option<BusinessProfile>> {
        let chat = self.archive.canonical_chat(&chat).await?;
        self.archive.allow_chat(&chat).await?;
        ensure!(
            chat.ends_with("@s.whatsapp.net") || chat.ends_with("@lid"),
            "Only people and businesses have a business profile"
        );
        let key = cache_key(&chat);
        let cached = self.archive.cached_asset(key.clone()).await?;
        let stored = cached
            .as_ref()
            .and_then(|cache| cache.data.as_deref())
            .and_then(|data| serde_json::from_slice::<BusinessProfile>(data).ok());
        if cached
            .as_ref()
            .is_some_and(|cache| cache.expires_at > crate::model::now())
        {
            return Ok(stored);
        }
        let Ok(client) = self.connected().await else {
            return Ok(stored);
        };
        // The lookup answers by phone number; a chat kept under its LID asks by its number too.
        let mut addresses = self.archive.chat_aliases(&chat).await?;
        addresses.sort_by_key(|jid| !jid.ends_with("@s.whatsapp.net"));
        addresses.retain(|jid| jid.ends_with("@s.whatsapp.net") || jid.ends_with("@lid"));
        let mut result = Ok(None);
        for address in addresses {
            result = fetch(&client, &address.parse()?).await;
            if !matches!(result, Ok(None)) {
                break;
            }
        }
        match result {
            Ok(profile) => {
                let data = profile.as_ref().map(serde_json::to_vec).transpose()?;
                self.archive
                    .cache_asset(key, "application/json".into(), data, CACHE_SECONDS)
                    .await?;
                Ok(profile)
            }
            Err(error) => {
                log::debug!("Business profile unavailable: {error:#}");
                let data = stored.as_ref().map(serde_json::to_vec).transpose()?;
                self.archive
                    .cache_asset(key, "application/json".into(), data, RETRY_SECONDS)
                    .await?;
                Ok(stored)
            }
        }
    }

    /// A catalog product's picture address, from the profile this chat last loaded. The
    /// desktop names products by id, so it never chooses what the service downloads.
    pub(crate) async fn product_image(&self, chat: &str, id: &str) -> Result<Option<String>> {
        let chat = self.archive.canonical_chat(chat).await?;
        let cached = self.archive.cached_asset(cache_key(&chat)).await?;
        let profile = cached
            .and_then(|cache| cache.data)
            .and_then(|data| serde_json::from_slice::<BusinessProfile>(&data).ok());
        Ok(profile
            .and_then(|profile| profile.products.into_iter().find(|p| p.id == id))
            .map(|product| product.image)
            .filter(|url| url.starts_with("https://")))
    }
}

async fn fetch(client: &Client, jid: &Jid) -> Result<Option<BusinessProfile>> {
    let Some(profile) =
        tokio::time::timeout(Duration::from_secs(10), client.get_business_profile(jid)).await??
    else {
        return Ok(None);
    };
    let hours = profile
        .business_hours
        .business_config
        .unwrap_or_default()
        .into_iter()
        .filter_map(|config| {
            let day = match config.day_of_week {
                DayOfWeek::Sunday => 0,
                DayOfWeek::Monday => 1,
                DayOfWeek::Tuesday => 2,
                DayOfWeek::Wednesday => 3,
                DayOfWeek::Thursday => 4,
                DayOfWeek::Friday => 5,
                DayOfWeek::Saturday => 6,
                _ => return None,
            };
            let mode = match config.mode {
                BusinessHourMode::Open24H => "open_24h".to_owned(),
                BusinessHourMode::SpecificHours => "specific_hours".to_owned(),
                BusinessHourMode::AppointmentOnly => "appointment_only".to_owned(),
                BusinessHourMode::Other(other) => other,
            };
            Some(BusinessHours {
                day,
                mode,
                open: config.open_time,
                close: config.close_time,
            })
        })
        .collect();
    // A business without a catalog answers with an error; the profile still shows.
    let catalog = tokio::time::timeout(
        Duration::from_secs(10),
        client.business().get_catalog(
            jid,
            &CatalogOptions::default()
                .with_limit(PRODUCTS)
                .with_image_dimensions(200, 200),
        ),
    )
    .await;
    let (products, more_products) = match catalog {
        Ok(Ok(catalog)) => (
            catalog
                .products
                .into_iter()
                .filter(|product| product.is_hidden != Some(true))
                .map(|product| BusinessProduct {
                    image: product
                        .images
                        .first()
                        .and_then(|image| {
                            image
                                .request_image_url
                                .clone()
                                .or_else(|| image.original_image_url.clone())
                        })
                        .unwrap_or_default(),
                    id: product.id,
                    name: product.name.unwrap_or_default(),
                    description: product.description.unwrap_or_default(),
                    price_1000: product.price.as_ref().map(|price| price.amount_1000),
                    currency: product
                        .price
                        .and_then(|price| price.currency)
                        .unwrap_or_default(),
                    url: product.url.unwrap_or_default(),
                })
                .collect(),
            catalog.after_cursor.is_some(),
        ),
        result => {
            log::debug!("Business catalog unavailable: {result:?}");
            (Vec::new(), false)
        }
    };
    Ok(Some(BusinessProfile {
        description: profile.description,
        categories: profile.categories.into_iter().map(|c| c.name).collect(),
        address: profile.address.unwrap_or_default(),
        email: profile.email.unwrap_or_default(),
        websites: profile.website,
        timezone: profile.business_hours.timezone.unwrap_or_default(),
        hours,
        products,
        more_products,
    }))
}
